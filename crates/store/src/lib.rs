// SPDX-License-Identifier: GPL-3.0-or-later

//! Durable append-only event log with projections, on SQLite in WAL mode.
//!
//! One writer thread owns the write connection. An append reduces the event,
//! writes the log row and the projection rows, and commits, all in one
//! transaction, so a crash leaves either all of it or none. Readers use a
//! separate read connection. Projections can always be rebuilt from the log.
//!
//! The API is blocking; async callers use a bounded worker pool (Part 2).

mod codec;
pub mod devices;
pub mod fix_causes;
pub mod health_log;
pub mod introspect;
pub mod migrations;
pub mod newproject;
pub mod nodes;
pub mod notify;
pub mod owner_sessions;
pub mod owner_steps;
pub mod read_log;
mod releases;
pub mod snapshot;
pub mod takeovers;
pub mod timings;

use mason_core::*;
use mason_engine::{reduce_in_place, ReduceError, Touched, World};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::sync::{Mutex, RwLock};
use std::thread::JoinHandle;

pub use codec::{
    decode as decode_event, encode as encode_event, kinds as event_kinds, state_name, CodecError,
};
pub use devices::{DeviceRow, PushTarget};
pub use fix_causes::FixCauseRow;
pub use introspect::{FindingRow, FullTestRow, ScheduleRow, StepHistoryRow, TriageRow};
pub use nodes::NodeRow;
pub use notify::{AnnouncementRow, DeliveryRow};
pub use read_log::{measure_reads, Hold, ReadMeasure};
pub use takeovers::TakeoverRow;

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    /// The reducer refused the event. Nothing was written.
    Rejected(ReduceError),
    Codec(CodecError),
    /// The log does not replay cleanly. Carries the sequence number.
    Corrupt {
        seq: u64,
        why: String,
    },
    /// Projections disagree with the log.
    Inconsistent(String),
    /// The disk is full: the last write failed with SQLITE_FULL and no probe has succeeded
    /// since. Nothing was written and the world is unchanged.
    Full,
    WriterGone,
    /// The database was migrated by a newer build than this one (#2376). Nothing was written.
    NewerSchema {
        db: u32,
        build: u32,
    },
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NewerSchema { db, build } => write!(
                f,
                "the database is at schema {db}, this build reads up to {build}"
            ),
            _ => write!(f, "{self:?}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// An explorer's close waiting for its veto window to pass (s254).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExploreClose {
    pub task: u64,
    pub kind: String,
    pub duplicate_of: Option<u64>,
    pub evidence: String,
    pub deadline_ms: u64,
    pub at_ms: u64,
}

/// A short fact about a project, from an answer the owner gave (#5060).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FactRow {
    /// Set by the store.
    pub id: u64,
    pub project: String,
    /// What the prompts and the owner read.
    pub text: String,
    /// The answer alone: what a later question is answered with.
    pub answer: String,
    /// The question it answered, and that question's key.
    pub question: String,
    pub qkey: String,
    pub who: String,
    pub at_ms: u64,
}

/// A task whose question joins another task's open card (#5060). It holds while both cards
/// still have these hashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinRow {
    pub task: u64,
    pub hash: String,
    pub primary: u64,
    pub primary_hash: String,
}

/// A deferred answer to a failed task's diagnosis card (#2518).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredRow {
    pub task: u64,
    pub blocker: u64,
    /// The picked option's index on the card.
    pub option: usize,
    /// The card's hash when it was picked.
    pub hash: String,
    pub diagnosis: u64,
    pub who: String,
    pub context: String,
    /// `waiting`, or `ended` (see `why`).
    pub status: String,
    pub why: String,
    pub at_ms: u64,
}

/// A diagnosis of a failed task (s250).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosisRow {
    pub id: u64,
    pub task: u64,
    pub at_ms: u64,
    pub verdict: String,
    /// The submitted arguments, as JSON text.
    pub args: String,
    pub status: String,
    pub decided_ms: u64,
    /// The decision card (JSON, options with their actions); empty for an older row.
    pub card: String,
    /// The `state_entered_at` of the failure this diagnosed (0: not known).
    pub failed_at: u64,
}

/// One decision of the recovery entry point for a failed or stalled task (task 1111).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryRow {
    pub id: u64,
    pub task: u64,
    pub at_ms: u64,
    /// What brought the task here: `step_failed`, `gave_up`, `stuck:task:N`, `panic`, ...
    pub cause: String,
    /// `session`, `waiting`, `attached`, `card`, `repaired`, `handoff`.
    pub decision: String,
    pub why: String,
    /// The `state_entered_at` of the failure or stall it speaks of.
    pub failed_at: u64,
}

/// What a suite did at a base commit (s246): failing names and every name, the executed count,
/// and why a base can be called red the same way as a branch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseProfile {
    pub failing: Vec<String>,
    pub names: Vec<String>,
    pub executed: usize,
    /// The build was red: its first error.
    pub build_error: Option<String>,
    /// The run executed too few tests to prove anything.
    pub vacuous: bool,
    /// The run was red.
    pub red: bool,
    /// The first error line of a red run.
    pub first_error: String,
}

/// A task waiting in its test step because the base is red the same way (s246).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseRedWait {
    pub task: u64,
    pub suite: String,
    /// `build`, `vacuous` or `nameless`.
    pub kind: String,
    pub first_error: String,
    /// The base commit the task was last found red against.
    pub base: String,
    pub text: String,
    pub at_ms: u64,
}

/// The most runs [`Store::record_first_run`] keeps of each kind, and so the largest
/// `[nodes] red_window`.
pub const FIRST_RUNS_KEPT: i64 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEvent {
    pub seq: u64,
    pub event: Event,
}

/// One thing the owner did to the pipeline (an override, an answer, an
/// approval): what the "interventions per landed task" metric counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterventionRow {
    pub id: u64,
    pub at: u64,
    pub kind: String,
    pub task: Option<u64>,
    pub project: String,
    pub who: String,
    pub detail: String,
    pub reason: String,
}

/// One window reading kept for the trend. Times are epoch seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageReading {
    pub account: String,
    pub window: String,
    pub at: u64,
    pub utilization: Option<f64>,
    pub resets_at: Option<u64>,
    pub state: String,
}

/// An account held back as a whole. Times are epoch milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountHold {
    pub account: String,
    /// limit | outage | overage | budget | manual
    pub kind: String,
    pub why: String,
    pub since_ms: u64,
    /// The provider's reset, when it gave one that could be read.
    pub until_ms: Option<u64>,
    /// The current backoff when there is no reset.
    pub backoff_ms: u64,
    /// When the next probe session may start (no reset known).
    pub probe_ms: u64,
    pub by: String,
}

/// The tokens and cost one step attempt reported. `None` means not reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageRun {
    pub attempt: String,
    pub task: u64,
    pub project: String,
    pub step: String,
    pub account: String,
    pub model: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_create: Option<u64>,
    pub cost_usd: Option<f64>,
    pub at: u64,
    /// The adapter that ran it ("claude", "codex", ...); empty when not recorded.
    pub adapter: String,
    /// How long the session ran, in milliseconds; 0 when not recorded.
    pub duration_ms: u64,
}

/// How full one agent session's context window got, in tokens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextRun {
    pub attempt: String,
    /// The CLI's session id; empty when it never said.
    pub session: String,
    /// The step run.
    pub run: u64,
    pub task: u64,
    pub project: String,
    pub step: String,
    pub peak_used: u64,
    pub final_used: u64,
    /// 0 when only a compaction was seen.
    pub window: u64,
    pub compactions: u32,
    pub at_ms: u64,
}

/// One reading per window per account is kept per this many seconds, unless
/// the window's state or reset changed.
pub const READING_GAP_SECS: u64 = 300;
/// Readings older than this are dropped on the next write.
pub const READING_KEEP_SECS: u64 = 8 * 86400;

/// A pause in force: `project` is empty for the whole pipeline; `mode` is
/// `all`, `claims` or `landing`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PauseRow {
    pub id: u64,
    pub project: String,
    pub mode: String,
    pub owner: String,
    pub created_at: u64,
    pub expires_at: u64,
}

fn landing_pause_ended_key(project: &str) -> String {
    format!("landing-pause-ended:{project}")
}

/// Keep when lifted pauses that held landing ended: their rows are gone.
fn note_landing_pause_end(
    c: &rusqlite::Connection,
    lifted: &[PauseRow],
    now_ms: u64,
) -> rusqlite::Result<()> {
    for r in lifted
        .iter()
        .filter(|r| matches!(r.mode.as_str(), "all" | "landing"))
    {
        c.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2
             WHERE CAST(value AS INTEGER) < CAST(?2 AS INTEGER)",
            params![
                landing_pause_ended_key(&r.project),
                r.expires_at.min(now_ms).to_string()
            ],
        )?;
    }
    Ok(())
}

/// A `pauses` row selected as id, project, mode, owner, created_at, expires_at.
fn pause_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PauseRow> {
    Ok(PauseRow {
        id: r.get::<_, i64>(0)? as u64,
        project: r.get(1)?,
        mode: r.get(2)?,
        owner: r.get(3)?,
        created_at: r.get::<_, i64>(4)? as u64,
        expires_at: r.get::<_, i64>(5)? as u64,
    })
}

/// An alert tied to a live condition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlertRow {
    pub key: String,
    pub kind: String,
    pub text: String,
    pub since: u64,
    pub cleared_at: Option<u64>,
    /// The owner has seen it: its noise stops, it stays visible while the condition holds.
    pub acked_at: Option<u64>,
    pub reminded_at: Option<u64>,
    /// A command the owner should run to clear it, to copy whole; empty for most alerts.
    pub command: String,
}

/// One suite round of a test step, for `mason report` (s1462).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundPhase {
    pub project: String,
    pub task: u64,
    pub suite: String,
    /// The test step's run id.
    pub round: u64,
    /// The fail-first phase's time; `None` when the round had none.
    pub phase1_ms: Option<u64>,
    /// The round ended red in that phase.
    pub red_first: bool,
    /// The expected time of what was then not run; `None` when not known.
    pub saved_ms: Option<u64>,
    /// From the suite's start to its red report; `None` for a round that was not red.
    pub first_red_ms: Option<u64>,
    pub at_ms: u64,
}

/// One phase of a suite in a test-step run (#1587): `phase` is `wait`, `fail-first`, `build`,
/// `run` or `rerun`. Times are unix ms; runner counts are `None` when not known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepPhase {
    pub task: u64,
    pub run: u64,
    pub suite: String,
    pub phase: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub granted: Option<u32>,
    pub wanted: Option<u32>,
}

/// A debt: something skipped by force and not yet paid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebtRow {
    pub id: u64,
    pub at: u64,
    pub task: u64,
    pub project: String,
    /// `suite:NAME` or `step:NAME`.
    pub scope: String,
    pub reason: String,
    pub owner: String,
    /// Run it again after landing.
    pub deferred: bool,
    /// `open`, `paid` or `waived`.
    pub status: String,
    /// How it was paid: the proof text. Empty while open.
    pub how: String,
    /// The commit its task landed, once known.
    pub landed: String,
    /// When a run last tried it and found the suite red (0: never tried).
    pub tried_at: u64,
    /// How many runs tried it (paid or red).
    pub attempts: u64,
    /// The last attempt's result: `red`, `green`, or empty when none.
    pub last_result: String,
    /// When it was waived (0: not), by whom and why. Status is then `waived`.
    pub waived_at: u64,
    pub waived_by: String,
    pub waive_reason: String,
    /// When it was paid (0: not).
    pub paid_at: u64,
    /// The failing tests of its last red run, sorted and joined by a newline (empty: that run
    /// named none).
    pub red_tests: String,
    /// How many red runs in a row failed on exactly `red_tests`.
    pub red_streak: u64,
    /// When the idle pass gave up on it and raised the stuck notice (0: it has not).
    pub stuck_at: u64,
    /// What the skip owes: one `suite:NAME`, `exit:ID` or `test:NAME` line each, recorded when
    /// the step or suite was skipped. Empty on a debt recorded before the list existed: it owes
    /// its scope.
    pub owed: String,
    /// The task's head commit when the skip was recorded (empty: unknown).
    pub head: String,
}

/// One recorded run of a suite on a host: `(ms, wait_ms, hit, at_ms, picked)`.
pub type PlacementRun = (u64, u64, bool, u64, u64);
/// `(ms, hit, picked, load_gha, load_jobs)` of a recorded run (#3144).
pub type PlacementLoad = (u64, bool, u64, u64, u64);

/// A batch the landing engine formed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchRow {
    pub id: u64,
    pub project: String,
    pub at: u64,
    pub finished_at: Option<u64>,
    /// `forming`, `merged`, `verifying`, `red`, `fixing`, `promoting`, `landed`, `parked`, `failed`.
    pub phase: String,
    /// Task ids, comma separated, in landing order.
    pub tasks: String,
    pub landed: String,
    pub parked: String,
    pub note: String,
    pub head: String,
    /// The verification round the batch is in (0 until the first one starts).
    pub round: u64,
    /// The base tip the batch was promoted onto (empty: not recorded).
    pub base_tip: String,
}

/// The CI ref, floor and run a batch waited on for a commit (#2616).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiRecord {
    pub ref_name: String,
    pub floor: u64,
    /// Empty until the trigger named the run.
    pub run: String,
    /// Reruns of jobs that never got a runner made by this wait.
    pub reruns: u32,
    /// The run attempts it asked to rerun, `run:attempt,...`.
    pub asked: String,
}

/// A member a batch held back: `deferred` to the next batch or `ejected` (sent back).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldBackRow {
    pub task: u64,
    pub kind: String,
    pub files: String,
    /// The batch-mates it conflicts with, `#1, #2`.
    pub mates: String,
}

/// How one post-land run ended (#3878).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostlandRun {
    pub project: String,
    /// The ids of the batches it ran for, comma separated; empty for an outside push.
    pub batches: String,
    pub tip: String,
    /// `range`, `owed`, `tier` or `outside`.
    pub kind: String,
    /// `green`, `red`, `unfinished` or `no_result`.
    pub outcome: String,
    pub detail: String,
    pub at_ms: u64,
    /// The range part was green or red and ran every suite the range's impact picked (#4462):
    /// it is the verdict of the landings in `batches`.
    pub complete: bool,
}

/// One entry of a batch into a landing step (`mason_core::landing_step`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchStepRow {
    pub batch: u64,
    /// The step's stable id: `forming`, `merging`, `lint`, ... `ended`.
    pub step: String,
    pub round: u64,
    pub entered_at: u64,
    /// `None` while the step is open.
    pub left_at: Option<u64>,
    /// `done`, `failed`, `interrupted`, `skipped`; for `post_land`, how the run ended
    /// (`green`, `red`, `unfinished`, `no_result`); for `ended`, how the batch ended.
    pub outcome: String,
}

fn batch_step_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BatchStepRow> {
    Ok(BatchStepRow {
        batch: r.get::<_, i64>(0)? as u64,
        step: r.get(1)?,
        round: r.get::<_, i64>(2)? as u64,
        entered_at: r.get::<_, i64>(3)? as u64,
        left_at: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        outcome: r.get(5)?,
    })
}

/// What a batch in its first verification kept so a restarted daemon can reopen it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeRow {
    /// `task:head` pairs, comma separated, in landing order.
    pub heads: String,
    /// The base tip the batch was built on.
    pub base: String,
    /// The integration slot it ran in.
    pub slot: u64,
}

/// One run of a batch's split search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSplitRow {
    pub round: u64,
    pub seq: u64,
    pub tasks: Vec<u64>,
    pub red: bool,
    pub why: String,
    pub at: u64,
}

/// What was done, or would be done, about a landed batch that turned the base red.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertRow {
    pub batch: u64,
    pub project: String,
    pub at: u64,
    /// `dry-run`, `held`, `reverting` (being pushed) or `reverted`.
    pub action: String,
    /// The commit of the first red run of the job that blamed the batch.
    pub red_sha: String,
    /// The revert commit (empty: none was made).
    pub revert: String,
    pub detail: String,
}

/// A batch entering a phase (s788).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPhaseRow {
    pub batch: u64,
    pub phase: String,
    pub at: u64,
}

/// Something a batch put on the outside: a candidate ref or a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefRow {
    pub id: u64,
    pub batch: u64,
    pub project: String,
    /// `ci` or `pr`.
    pub kind: String,
    /// The branch name on the remote.
    pub name: String,
    pub number: Option<u64>,
}

/// A tracker item imported as a task, with what the tracker last said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackerItemRow {
    pub project: String,
    pub number: u64,
    pub task: u64,
    pub title: String,
    pub body: String,
    pub priority: String,
    pub open: bool,
    /// The task state last mirrored out to the tracker (`landed`, `failed`, ...).
    pub mirrored: String,
    /// Whether the issue carried the project's label at the last look (`None`: not looked
    /// at since this was recorded). Decision 0131.
    pub labelled: Option<bool>,
}

/// A proposal a cap refused, kept as one row per duplicate group (#1494).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldProposal {
    pub id: u64,
    pub project: String,
    pub source: String,
    pub from_task: Option<u64>,
    pub title: String,
    pub body: String,
    pub evidence: String,
    pub reason: String,
    pub count: u32,
    pub first_at: u64,
    pub last_at: u64,
    /// The tasks whose agents reported it, oldest first (`from_task` is the first).
    pub reporters: Vec<u64>,
    /// The proposed task it was filed as once enough tasks had reported it.
    pub filed_task: Option<u64>,
}

/// The owner's standing approval of protected-file changes in one project (#2496).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingApproval {
    pub project: u64,
    pub by: String,
    pub at: u64,
    /// `None`: until the owner turns it off.
    pub expires_at: Option<u64>,
}

impl StandingApproval {
    /// Is it in force at `now_ms`? An expired grant counts as none.
    pub fn live_at(&self, now_ms: u64) -> bool {
        self.expires_at.is_none_or(|e| now_ms < e)
    }
}

/// The owner's testing pause of one project (#2811): the set of tasks it fast-tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestingPause {
    pub id: u64,
    pub project: u64,
    pub started_by: String,
    pub reason: String,
    pub started_at: u64,
    pub expires_at: u64,
    /// `landing` or `all`.
    pub scope: String,
    /// `waiting`, `waiting_and_testing`, `until_empty` or `list`.
    pub set_kind: String,
    pub tasks: Vec<u64>,
    pub ended_at: Option<u64>,
    pub end_reason: String,
    /// The batch size landing forms at while the pause is on (#2812).
    pub batch_size: u64,
}

impl TestingPause {
    /// In force at `now_ms`: not ended and not expired.
    pub fn live_at(&self, now_ms: u64) -> bool {
        self.ended_at.is_none() && now_ms < self.expires_at
    }
}

fn testing_pause_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TestingPause> {
    let tasks: String = r.get(8)?;
    Ok(TestingPause {
        id: r.get::<_, i64>(0)? as u64,
        project: r.get::<_, i64>(1)? as u64,
        started_by: r.get(2)?,
        reason: r.get(3)?,
        started_at: r.get::<_, i64>(4)? as u64,
        expires_at: r.get::<_, i64>(5)? as u64,
        scope: r.get(6)?,
        set_kind: r.get(7)?,
        tasks: tasks.split(',').filter_map(|t| t.parse().ok()).collect(),
        ended_at: r.get::<_, Option<i64>>(9)?.map(|e| e as u64),
        end_reason: r.get(10)?,
        batch_size: r.get::<_, i64>(11)?.max(1) as u64,
    })
}

const TESTING_PAUSE_COLS: &str = "id, project, started_by, reason, started_at, expires_at, scope, \
     set_kind, tasks, ended_at, end_reason, batch_size";

fn standing_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StandingApproval> {
    Ok(StandingApproval {
        project: r.get::<_, i64>(0)? as u64,
        by: r.get(1)?,
        at: r.get::<_, i64>(2)? as u64,
        expires_at: r.get::<_, Option<i64>>(3)?.map(|e| e as u64),
    })
}

/// A self-change waiting for (or given) the owner's approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldRow {
    pub task: u64,
    /// The commit the hold was judged at; empty on a row from before holds named one.
    pub head: String,
    pub diff_hash: String,
    pub reasons: String,
    pub at: u64,
    pub approved_by: Option<String>,
    pub approved_at: Option<u64>,
}

/// One release asset's cumulative download count, as seen at `seen_at` (ms) (#1974).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRow {
    pub project: String,
    pub repo: String,
    pub release_id: u64,
    pub tag: String,
    /// ms since the epoch; 0 when GitHub gave none.
    pub published_at: u64,
    pub asset_id: u64,
    pub asset_name: String,
    pub count: u64,
    pub seen_at: u64,
}

/// What the owner decided about an open issue that is not a task (intake).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeDecisionRow {
    pub project: String,
    pub number: u64,
    /// `take`, `take-proposed`, `take-queued` or `dismiss`.
    pub decision: String,
    pub by: String,
    pub at_ms: u64,
    pub reason: String,
}

/// A crash-service issue that got a task (s1418).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashIntakeRow {
    pub project: String,
    /// The service, such as `sentry`.
    pub source: String,
    pub issue_id: String,
    /// The task last filed for the issue.
    pub task: u64,
    /// The regression it was filed for; `None` if the issue was new.
    pub marker: Option<String>,
    pub filed_at: u64,
}

fn crash_intake_row(r: &rusqlite::Row) -> rusqlite::Result<CrashIntakeRow> {
    Ok(CrashIntakeRow {
        project: r.get(0)?,
        source: r.get(1)?,
        issue_id: r.get(2)?,
        task: r.get::<_, i64>(3)? as u64,
        marker: Some(r.get::<_, String>(4)?).filter(|m| !m.is_empty()),
        filed_at: r.get::<_, i64>(5)? as u64,
    })
}

/// A proposal: a task plus what the agent saw and where it was routed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalRow {
    pub task: u64,
    pub project: String,
    /// `agent`, `outside` or `owner`.
    pub source: String,
    /// `normal` or `blocks`.
    pub severity: String,
    /// `project` or `pipeline`.
    pub route: String,
    /// The task whose agent filed it.
    pub filed_by: Option<u64>,
    pub title: String,
    pub body: String,
    pub evidence: String,
    pub key: String,
    /// `open`, `approved` or `rejected`.
    pub status: String,
    pub reject_reason: String,
    /// `local`, `previewed` or `published`.
    pub publish_state: String,
    /// For an improvement: `write` or `fork`. Empty for the rest.
    pub access: String,
    pub branch: String,
    pub pr: Option<u64>,
    /// `open`, `merged`, `closed` or `conflict` once a pull request exists.
    pub pr_state: String,
    /// The rule that chose proposed or queued, such as `proposals.introspection.low_small`.
    /// Empty for rows filed before it was recorded.
    pub decided_by: String,
    pub at: u64,
}

/// A number MASON reserved for a task: a decision record, or an exit script / stage note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationRow {
    pub task: u64,
    /// `decision` or `exit`.
    pub kind: String,
    pub number: u32,
    /// The task was cancelled: the number is not reused.
    pub released: bool,
    pub at: u64,
}

/// A project's landing freeze: its post-land tier is red, so only the fix may land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreezeRow {
    pub project: String,
    pub since: u64,
    pub reason: String,
    pub fix_task: Option<u64>,
    /// Who set it: `post-land` or `ci` (the base-branch CI watch).
    pub source: String,
}

/// A runtime configuration override. Every one has an owner and an expiry:
/// switches expire (Part 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverrideRow {
    pub id: i64,
    pub project: String,
    pub key: String,
    pub value: String,
    pub owner: String,
    pub created_at: u64,
    pub expires_at: u64,
}

/// A step host that was lost without an exit record, with what was known about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostLossRow {
    pub host_id: String,
    pub task: u64,
    pub run: u64,
    pub step: String,
    pub lost_at_ms: u64,
    /// The report text: "host pid 1234 gone at 16:16:53, killed by signal 9, ...".
    pub detail: String,
    /// The step was run again on a fresh host (false: this loss failed the step).
    pub retried: bool,
}

/// A task's force mark (#2391): bound to the head the owner saw, for a limited time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForceMark {
    pub at: u64,
    pub owner: String,
    /// `None` on a row written before the binding: it never counts.
    pub head: Option<String>,
    pub expires_at: Option<u64>,
}

impl ForceMark {
    /// Does the mark count at `now_ms`, for `head`?
    pub fn live_for(&self, head: &str, now_ms: u64) -> bool {
        let (Some(bound), Some(end)) = (self.head.as_deref(), self.expires_at) else {
            return false;
        };
        now_ms < end && !head.is_empty() && head == bound
    }
}

/// One session start of a step run: what was asked for and what was launched.
/// Empty strings mean "none" (no tier, the CLI's own default model, no effort).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchRow {
    pub run: u64,
    pub seq: u64,
    pub task: u64,
    pub step: String,
    /// `launch`, `retry` or `reattach`.
    pub kind: String,
    pub tier: String,
    pub level: String,
    /// What the mapping alone asked for.
    pub req_model: String,
    pub req_effort: String,
    /// What was passed to the CLI.
    pub model: String,
    pub effort: String,
    pub provider: String,
    pub model_from: String,
    pub effort_from: String,
    pub retry_n: u32,
    pub retry_max: u32,
    pub moved_up_from: String,
    pub overridden: bool,
    /// The model the CLI said it used, when it said.
    pub reported_model: String,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Appended {
    pub seq: u64,
    pub effects: Vec<Effect>,
}

/// How long a full store goes between probe appends, in milliseconds. While the store is
/// known full, one append per interval is let through to find out whether room came back.
pub const FULL_PROBE_INTERVAL_MS: u64 = 30_000;

/// The open debts as `(id, task, scope)`.
pub type OpenDebts = Arc<Vec<(u64, u64, String)>>;

/// Scopes and their source reasons from the same read of the open debts.
pub struct OpenDebtSnapshot {
    pub scopes: OpenDebts,
    pub reasons: std::collections::HashMap<u64, String>,
}

/// State the writer thread and the callers of `append` share: whether the last write failed
/// for want of disk, and how often the log was replayed.
#[derive(Default)]
struct Shared {
    /// Milliseconds when a write first failed with SQLITE_FULL; 0 when the store is not full.
    full_since: AtomicU64,
    /// Milliseconds of the last append let through while full.
    last_probe: AtomicU64,
    replays: AtomicU64,
    /// The probe interval in force; `FULL_PROBE_INTERVAL_MS` unless a test changed it.
    probe_interval: AtomicU64,
    /// Bumped after every write that adds an open debt or closes one, so a reader holding a
    /// copy of the open set knows whether it is still the open set.
    debt_epoch: AtomicU64,
    /// Bumped after every write to the known-red ledger that can excuse a red (s3879), so a
    /// batch judging one knows to read the ledger again.
    ledger_epoch: AtomicU64,
    /// The open debts as `(id, task, scope)`, with the epoch they were read at.
    open_debts: Mutex<Option<(u64, Arc<OpenDebtSnapshot>)>>,
    /// How many times the table was read for it (a test's count).
    open_debt_reads: AtomicU64,
    /// How many times [`Store::green_rows_of`] read the greens (a test's count).
    green_rows_reads: AtomicU64,
    /// The world as of the last commit, published by the writer after each one. `world()`
    /// reads it and never queues behind the writer.
    published: RwLock<Option<Arc<World>>>,
}

impl Shared {
    fn publish(&self, w: &Arc<World>) {
        *self.published.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(w));
    }
}

/// How many read connections every thread shares.
const READERS: usize = 3;

/// `ids` as the inside of an SQL `IN (...)`; `NULL`, which matches nothing, when there are none.
fn id_list(ids: &[u64]) -> String {
    if ids.is_empty() {
        return "NULL".into();
    }
    ids.iter()
        .map(|i| (*i as i64).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

thread_local! {
    static READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times the calling thread has taken a read connection (a test's count: a view built
/// on this thread reads no more for many rows than for few).
pub fn reads_on_this_thread() -> u64 {
    READS.with(std::cell::Cell::get)
}

/// How many more are kept for interactive threads ([`mark_thread_interactive`]): one for each of
/// the daemon's view threads, so a view never waits for a background read.
const RESERVED_READERS: usize = 4;

thread_local! {
    static INTERACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Say that this thread does interactive work: its reads may use the reserved connections.
pub fn mark_thread_interactive() {
    INTERACTIVE.set(true);
}

/// Run background work on an interactive thread: while `f` runs, its reads use the shared
/// connections only.
pub fn in_background<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            INTERACTIVE.set(self.0);
        }
    }
    let _restore = Restore(INTERACTIVE.replace(false));
    f()
}

/// One set of read connections, as `mason status` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderSet {
    pub connections: usize,
    pub in_use: usize,
    /// Threads waiting for a connection. An interactive thread waits for either set and is
    /// counted on the reserved one.
    pub waiting: usize,
}

/// Both sets of read connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderStats {
    pub shared: ReaderSet,
    pub reserved: ReaderSet,
}

/// Read connections that are free, and who waits for one.
#[derive(Default)]
struct FreeReaders {
    shared: Vec<Connection>,
    reserved: Vec<Connection>,
    background_waiting: usize,
    interactive_waiting: usize,
}

/// A small pool of read-only connections in two sets, so reads wait only when all of those
/// their thread may use are busy.
struct ReaderPool {
    free: Mutex<FreeReaders>,
    /// Woken when a shared connection is returned.
    background: std::sync::Condvar,
    /// Woken when a connection of either set is returned.
    interactive: std::sync::Condvar,
    /// Who holds a connection and who held one long.
    log: read_log::ReadLog,
}

struct ReaderGuard<'a> {
    pool: &'a ReaderPool,
    conn: Option<Connection>,
    reserved: bool,
    /// Its entry in the pool's [`read_log::ReadLog`].
    held: u64,
}

impl std::ops::Deref for ReaderGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("connection held")
    }
}

impl Drop for ReaderGuard<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.conn.take() {
            self.pool.log.release(self.held);
            let mut g = self.pool.free.lock().unwrap_or_else(|e| e.into_inner());
            if self.reserved {
                g.reserved.push(c);
            } else {
                g.shared.push(c);
                self.pool.background.notify_one();
            }
            self.pool.interactive.notify_one();
        }
    }
}

fn open_reader(path: &Path) -> Result<Connection, StoreError> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.pragma_update(None, "busy_timeout", 5000)?;
    temp_in_memory(&c)?;
    Ok(c)
}

impl ReaderPool {
    fn open(path: &Path) -> Result<ReaderPool, StoreError> {
        let set = |n| {
            (0..n)
                .map(|_| open_reader(path))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(ReaderPool {
            free: Mutex::new(FreeReaders {
                shared: set(READERS)?,
                reserved: set(RESERVED_READERS)?,
                ..Default::default()
            }),
            background: std::sync::Condvar::new(),
            interactive: std::sync::Condvar::new(),
            log: read_log::ReadLog::default(),
        })
    }

    /// Take a connection for `call`, the store method or closure that reads.
    fn get(&self, call: &'static str) -> ReaderGuard<'_> {
        READS.with(|n| n.set(n.get() + 1));
        let asked = std::time::Instant::now();
        let interactive = INTERACTIVE.get();
        let mut g = self.free.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let reserved = interactive.then(|| g.reserved.pop()).flatten();
            let from_reserved = reserved.is_some();
            if let Some(c) = reserved.or_else(|| g.shared.pop()) {
                drop(g);
                read_log::note_wait(asked.elapsed());
                return ReaderGuard {
                    pool: self,
                    conn: Some(c),
                    reserved: from_reserved,
                    held: self.log.take(call),
                };
            }
            g = if interactive {
                g.interactive_waiting += 1;
                let mut g = self.interactive.wait(g).unwrap_or_else(|e| e.into_inner());
                g.interactive_waiting -= 1;
                g
            } else {
                g.background_waiting += 1;
                let mut g = self.background.wait(g).unwrap_or_else(|e| e.into_inner());
                g.background_waiting -= 1;
                g
            };
        }
    }

    fn stats(&self) -> ReaderStats {
        let g = self.free.lock().unwrap_or_else(|e| e.into_inner());
        ReaderStats {
            shared: ReaderSet {
                connections: READERS,
                in_use: READERS - g.shared.len(),
                waiting: g.background_waiting,
            },
            reserved: ReaderSet {
                connections: RESERVED_READERS,
                in_use: RESERVED_READERS - g.reserved.len(),
                waiting: g.interactive_waiting,
            },
        }
    }
}

/// Every shared read connection, held until this is dropped ([`Store::hold_shared_readers`]).
#[doc(hidden)]
pub struct HeldReaders<'a> {
    _held: Vec<ReaderGuard<'a>>,
}

fn is_sqlite_full(e: &StoreError) -> bool {
    matches!(
        e,
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(f, _))
            if f.code == rusqlite::ErrorCode::DiskFull
    )
}

enum Cmd {
    Append(Event, u64, Sender<Result<Appended, StoreError>>),
    Rebuild(Sender<Result<Arc<World>, StoreError>>),
    Bug(u64, String, String, Sender<Result<(), StoreError>>),
    /// Run a write on the writer thread, so there is still only one writer.
    Write(Box<dyn FnOnce(&Connection) + Send>),
    Shutdown,
}

pub struct Store {
    tx: Sender<Cmd>,
    /// Events the start-up reduced to build the world (the tail after a snapshot, or all).
    replayed: u64,
    reader: ReaderPool,
    writer: Option<JoinHandle<()>>,
    path: PathBuf,
    shared: Arc<Shared>,
}

fn open_write(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let db = migrations::version(&conn)?;
    if db > migrations::SCHEMA_VERSION {
        return Err(StoreError::NewerSchema {
            db,
            build: migrations::SCHEMA_VERSION,
        });
    }
    migrations::migrate_to(&mut conn, migrations::SCHEMA_VERSION)?;
    // After the migrations: one that builds an index over the whole log should still spill.
    temp_in_memory(&conn)?;
    Ok(conn)
}

/// Keep SQLite's sorter and temporary B-trees in memory (stage s4084). With the
/// default they spill to a temporary file once they pass the page cache, so a view the
/// monitors poll, whose query sorts a few megabytes, wrote that much to the SSD every time.
/// Nothing durable is in them.
fn temp_in_memory(conn: &Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

/// `PRAGMA quick_check` on the database file at `path`: empty when it is sound, else the
/// first lines of the report (at most 5). A file that cannot be read as a database is
/// reported as one line.
pub fn quick_check_file(path: impl AsRef<Path>) -> Result<Vec<String>, StoreError> {
    let conn = Connection::open_with_flags(
        path.as_ref(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let mut st = match conn.prepare("PRAGMA quick_check(5)") {
        Ok(st) => st,
        Err(e) => return Ok(vec![e.to_string()]),
    };
    let rows = match st.query_map([], |r| r.get::<_, String>(0)) {
        Ok(r) => r,
        Err(e) => return Ok(vec![e.to_string()]),
    };
    let mut out = vec![];
    for r in rows {
        match r {
            Ok(l) if l == "ok" => {}
            Ok(l) => out.push(l),
            Err(e) => {
                out.push(e.to_string());
                break;
            }
        }
    }
    Ok(out)
}

/// What a database needs from a build that reads it (#2376): its schema `user_version` and the
/// set of event kinds ever appended. Read-only and `Store`-free, so a loader can ask before any
/// build opens the store. A database with no `kinds` row (never opened by a build that records
/// it) reports the kinds found in its log.
pub fn db_needs(
    path: impl AsRef<Path>,
) -> Result<(u32, std::collections::BTreeSet<String>), StoreError> {
    let conn = Connection::open_with_flags(
        path.as_ref(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let v = migrations::version(&conn)?;
    let row: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'kinds'", [], |r| {
            r.get(0)
        })
        .optional()?;
    let kinds = match row {
        Some(s) => s
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        None => {
            let mut st = conn.prepare("SELECT DISTINCT kind FROM events")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<_, _>>()?
        }
    };
    Ok((v, kinds))
}

/// The last event sequence number of the database at `path`, read-only (0: no events).
pub fn db_last_seq(path: impl AsRef<Path>) -> Result<u64, StoreError> {
    let conn = Connection::open_with_flags(
        path.as_ref(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    last_seq(&conn)
}

fn load_kinds(conn: &Connection) -> rusqlite::Result<std::collections::BTreeSet<String>> {
    let row: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'kinds'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(row
        .map(|s| {
            s.lines()
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default())
}

fn read_events(
    conn: &Connection,
    after: u64,
    limit: usize,
) -> Result<Vec<StoredEvent>, StoreError> {
    let mut st = conn.prepare(
        "SELECT seq, at, kind, payload FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let rows = st.query_map(params![after as i64, limit as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = vec![];
    for row in rows {
        let (seq, at, kind, payload) = row?;
        let kind = codec::decode(&kind, &payload).map_err(StoreError::Codec)?;
        out.push(StoredEvent {
            seq: seq as u64,
            event: Event {
                at: Timestamp(at as u64),
                kind,
            },
        });
    }
    Ok(out)
}

fn last_seq(conn: &Connection) -> Result<u64, StoreError> {
    let n: Option<i64> = conn.query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
    Ok(n.unwrap_or(0) as u64)
}

/// Replay the whole log through the reducer.
fn replay(conn: &Connection) -> Result<World, StoreError> {
    Ok(replay_from(conn, World::new(), 0)?.0)
}

/// Reduce the events after `after` into `world` (the world as of event `after`). Returns
/// the world and how many events it reduced.
fn replay_from(
    conn: &Connection,
    mut world: World,
    mut after: u64,
) -> Result<(World, u64), StoreError> {
    let mut n = 0;
    loop {
        let batch = read_events(conn, after, 5000)?;
        let Some(last) = batch.last() else {
            return Ok((world, n));
        };
        after = last.seq;
        for se in batch {
            // In place: an error here is fatal, so there is nothing to roll back.
            reduce_in_place(&mut world, &se.event).map_err(|e| StoreError::Corrupt {
                seq: se.seq,
                why: format!("{e:?}"),
            })?;
            n += 1;
        }
    }
}

/// How many events between world snapshots unless `MASON_SNAPSHOT_EVERY` says otherwise.
pub const SNAPSHOT_EVERY: u64 = 5000;

fn snapshot_interval() -> u64 {
    std::env::var("MASON_SNAPSHOT_EVERY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(SNAPSHOT_EVERY)
}

/// Write a snapshot of `world` at `seq` unless `every` is 0. A snapshot is only a cache,
/// so a failure to write one is reported and otherwise ignored.
fn snapshot_if_due(conn: &Connection, world: &World, seq: u64, newest: u64, every: u64) -> u64 {
    if every == 0 || seq == 0 || seq < newest + every {
        return newest;
    }
    match snapshot::write(conn, seq, world) {
        Ok(()) => seq,
        Err(e) => {
            eprintln!("warning: could not write a world snapshot at {seq}: {e}");
            newest
        }
    }
}

fn activity_parts(a: &Activity) -> (&'static str, String) {
    match a {
        Activity::Idle => ("idle", String::new()),
        Activity::Running => ("running", String::new()),
        Activity::Waiting(w) => ("waiting", format!("{w:?}")),
        Activity::Held(b) => ("held", format!("{b:?}")),
        Activity::Paused => ("paused", String::new()),
    }
}

fn task_line(t: &Task) -> String {
    let (k, d) = activity_parts(&t.activity);
    format!(
        "task {}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        t.id.0,
        t.project.0,
        t.title,
        codec::state_name(t.state),
        k,
        d,
        codec::priority_name(t.priority),
        t.enqueued_at.0,
        t.failures,
        t.decision.map_or("-".into(), |d| d.0.to_string()),
        t.step,
        t.route.map_or("", |r| r.name()),
        t.def,
    )
}

/// What the projection tables should contain for `w`, as sorted lines.
fn dump_world(w: &World) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    v.extend(
        w.projects
            .values()
            .map(|p| format!("project {}|{}", p.id.0, p.name)),
    );
    v.extend(w.tasks.values().map(task_line));
    v.extend(w.decisions.values().map(|d| {
        format!(
            "decision {}|{}|{}|{}",
            d.id.0,
            d.task.0,
            d.question,
            d.answer.as_deref().unwrap_or("-")
        )
    }));
    v.extend(w.releases.values().map(releases::line));
    v.sort();
    v
}

/// What the projection tables actually contain, in the same format.
/// The first `max` lines where two dumps differ (`want` / `got`), each cut to 300 characters,
/// and the total count of differing lines: a small error instead of both whole dumps.
fn dump_diff(want: &[String], got: &[String], max: usize) -> String {
    let cut = |l: &str| -> String { l.chars().take(300).collect() };
    let n = want.len().max(got.len());
    let mut total = 0;
    let mut out = String::new();
    for i in 0..n {
        let (w, g) = (want.get(i), got.get(i));
        if w == g {
            continue;
        }
        total += 1;
        if total <= max {
            out.push_str(&format!(
                " line {i}: want {:?} got {:?}\n",
                w.map(|l| cut(l)),
                g.map(|l| cut(l))
            ));
        }
    }
    out.push_str(&format!(
        " {total} differing line(s) ({} want, {} got)",
        want.len(),
        got.len()
    ));
    out
}

fn dump_db(conn: &Connection) -> Result<Vec<String>, StoreError> {
    let mut v: Vec<String> = vec![];
    let mut st = conn.prepare("SELECT id, name FROM projects")?;
    for r in st.query_map([], |r| {
        Ok(format!(
            "project {}|{}",
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?
        ))
    })? {
        v.push(r?);
    }
    let mut st = conn.prepare(
        "SELECT id, project, title, state, activity_kind, activity_detail, priority,
                enqueued_at, failures, decision, step, route, def FROM tasks",
    )?;
    let rows = st.query_map([], |r| {
        let dec: Option<i64> = r.get(9)?;
        Ok(format!(
            "task {}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            dec.map_or("-".into(), |d| d.to_string()),
            r.get::<_, String>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, String>(12)?,
        ))
    })?;
    for r in rows {
        v.push(r?);
    }
    let mut st = conn.prepare("SELECT id, task, question, answer FROM decisions")?;
    let rows = st.query_map([], |r| {
        let a: Option<String> = r.get(3)?;
        Ok(format!(
            "decision {}|{}|{}|{}",
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            a.unwrap_or_else(|| "-".into())
        ))
    })?;
    for r in rows {
        v.push(r?);
    }
    v.extend(
        releases::read_all(conn, None, None)?
            .iter()
            .map(releases::line),
    );
    v.sort();
    Ok(v)
}

fn write_project(conn: &Connection, p: &Project) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO projects(id, name) VALUES (?1, ?2)",
        params![p.id.0 as i64, p.name],
    )?;
    Ok(())
}

fn write_task(conn: &Connection, t: &Task) -> rusqlite::Result<()> {
    let (k, d) = activity_parts(&t.activity);
    conn.execute(
        "INSERT OR REPLACE INTO tasks(id, project, title, state, activity_kind, activity_detail,
                                      priority, enqueued_at, failures, decision, step, route, def)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            t.id.0 as i64,
            t.project.0 as i64,
            t.title,
            codec::state_name(t.state),
            k,
            d,
            codec::priority_name(t.priority),
            t.enqueued_at.0 as i64,
            t.failures,
            t.decision.map(|d| d.0 as i64),
            t.step,
            t.route.map_or("", |r| r.name()),
            t.def,
        ],
    )?;
    Ok(())
}

fn write_decision(conn: &Connection, d: &Decision) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO decisions(id, task, question, answer) VALUES (?1, ?2, ?3, ?4)",
        params![d.id.0 as i64, d.task.0 as i64, d.question, d.answer],
    )?;
    Ok(())
}

/// Write every projection row for `w`.
fn write_all(conn: &Connection, w: &World) -> rusqlite::Result<()> {
    for p in w.projects.values() {
        write_project(conn, p)?;
    }
    for t in w.tasks.values() {
        write_task(conn, t)?;
    }
    for d in w.decisions.values() {
        write_decision(conn, d)?;
    }
    for r in w.releases.values() {
        releases::write_record(conn, r)?;
    }
    Ok(())
}

/// Write the rows an event touched, as they now are in `w`.
fn write_touched(conn: &Connection, w: &World, t: &Touched) -> rusqlite::Result<()> {
    for p in t.projects.iter().filter_map(|id| w.projects.get(id)) {
        write_project(conn, p)?;
    }
    for x in t.tasks.iter().filter_map(|id| w.tasks.get(id)) {
        write_task(conn, x)?;
    }
    for d in t.decisions.iter().filter_map(|id| w.decisions.get(id)) {
        write_decision(conn, d)?;
    }
    for r in t.releases.iter().filter_map(|id| w.releases.get(id)) {
        releases::write_record(conn, r)?;
    }
    Ok(())
}

fn set_projected(conn: &Connection, seq: u64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('projected_seq', ?1)",
        params![seq.to_string()],
    )?;
    Ok(())
}

fn projected_seq(conn: &Connection) -> Result<u64, StoreError> {
    let v: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'projected_seq'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(v.and_then(|s| s.parse().ok()).unwrap_or(0))
}

/// Run one [`Store::write`] closure all or nothing. Immediate, so a closure that reads before
/// it writes cannot lose the write lock in between.
fn in_transaction<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    // Dropping the transaction without the commit rolls it back.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let v = f(&tx)?;
    tx.commit()?;
    Ok(v)
}

/// Drop and rewrite every projection from the log, in one transaction.
fn rebuild(conn: &mut Connection) -> Result<Arc<World>, StoreError> {
    let tx = conn.transaction()?;
    let world = replay(&tx)?;
    tx.execute_batch(
        "DELETE FROM releases; DELETE FROM decisions; DELETE FROM tasks; DELETE FROM projects;",
    )?;
    write_all(&tx, &world)?;
    set_projected(&tx, last_seq(&tx)?)?;
    tx.commit()?;
    Ok(Arc::new(world))
}

/// The writer thread. A panic here must never leave the store half alive (every append and
/// every `world()` would fail for the life of the process while the daemon still answers),
/// so it ends the process: launchd restarts it, recovery runs, and a build that keeps doing
/// this is rolled back by the existing rule.
fn writer_loop(
    conn: Connection,
    world: Arc<World>,
    rx: std::sync::mpsc::Receiver<Cmd>,
    shared: Arc<Shared>,
    every: u64,
    newest: u64,
) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        writer_run(conn, world, rx, shared, every, newest)
    }));
    if let Err(e) = r {
        let what = e
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| e.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        eprintln!(
            "FATAL: the store writer thread panicked ({what}); exiting so the daemon is restarted"
        );
        std::process::exit(WRITER_PANIC_EXIT);
    }
}

/// The exit status when the writer thread panics (EX_SOFTWARE).
pub const WRITER_PANIC_EXIT: i32 = 70;

fn writer_run(
    mut conn: Connection,
    mut world: Arc<World>,
    rx: std::sync::mpsc::Receiver<Cmd>,
    shared: Arc<Shared>,
    every: u64,
    mut newest: u64,
) {
    let mut kinds = load_kinds(&conn).expect("read the recorded event kinds");
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Shutdown => break,
            Cmd::Rebuild(reply) => {
                shared.replays.fetch_add(1, Ordering::SeqCst);
                let r = rebuild(&mut conn);
                if let Ok(w) = &r {
                    world = Arc::clone(w);
                    shared.publish(&world);
                }
                let _ = reply.send(r);
            }
            Cmd::Write(f) => f(&conn),
            Cmd::Bug(at, kind, detail, reply) => {
                let r = conn
                    .execute(
                        "INSERT INTO bugs(at, kind, detail) VALUES (?1, ?2, ?3)",
                        params![at as i64, kind, detail],
                    )
                    .map(|_| ())
                    .map_err(StoreError::from);
                let _ = reply.send(r);
            }
            Cmd::Append(ev, now_ms, reply) => {
                let r = append_one(&mut conn, &mut world, &mut kinds, &ev);
                // Published before the reply, so a caller whose append returned reads it.
                if r.is_ok() {
                    shared.publish(&world);
                }
                // After the commit, outside the append's transaction: a snapshot is a cache,
                // so nothing it does can fail or undo the append.
                if let Ok(a) = &r {
                    newest = snapshot_if_due(&conn, &world, a.seq, newest, every);
                }
                match &r {
                    Ok(_) => shared.full_since.store(0, Ordering::SeqCst),
                    Err(e) if is_sqlite_full(e) => {
                        let _ = shared.full_since.compare_exchange(
                            0,
                            now_ms.max(1),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        );
                        shared.last_probe.store(now_ms, Ordering::SeqCst);
                    }
                    Err(_) => {}
                }
                let r = r.map_err(|e| {
                    if is_sqlite_full(&e) {
                        StoreError::Full
                    } else {
                        e
                    }
                });
                let _ = reply.send(r);
            }
        }
    }
}

/// Reduce `ev` into a copy of the writer's world, persist it, and swap the copy in only after
/// the transaction commits. A refused event or a failed write changes nothing: the live world
/// is never touched, so a failure needs no replay of the log (#2404).
///
/// This trades the per-append copy that the earlier in-place reduce avoided for a failure path
/// that is cheap and cannot panic. The copy cost was not measured against the live store.
fn append_one(
    conn: &mut Connection,
    world: &mut Arc<World>,
    kinds: &mut std::collections::BTreeSet<String>,
    ev: &Event,
) -> Result<Appended, StoreError> {
    let mut next = World::clone(world);
    let (effects, touched) = reduce_in_place(&mut next, ev).map_err(StoreError::Rejected)?;
    let seq = persist(conn, &next, kinds, ev, &touched)?;
    *world = Arc::new(next);
    Ok(Appended { seq, effects })
}

fn persist(
    conn: &mut Connection,
    world: &World,
    kinds: &mut std::collections::BTreeSet<String>,
    ev: &Event,
    touched: &Touched,
) -> Result<u64, StoreError> {
    let (kind, payload) = codec::encode(&ev.kind);
    let tx = conn.transaction()?;
    // The set of kinds is rewritten only when this one is new to it, so the common append
    // costs nothing (#2376).
    let new_kind = !kinds.contains(kind);
    if new_kind {
        let mut all = kinds.clone();
        all.insert(kind.to_string());
        let joined = all.into_iter().collect::<Vec<_>>().join("\n");
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('kinds', ?1)",
            params![joined],
        )?;
    }
    tx.execute(
        "INSERT INTO events(at, kind, payload) VALUES (?1, ?2, ?3)",
        params![ev.at.0 as i64, kind, payload],
    )?;
    let seq = tx.last_insert_rowid() as u64;
    // A retry or send-back revokes Force before the next step can run, even at the same SHA.
    if let EventKind::Retried { task, .. }
    | EventKind::SentBack { task, .. }
    | EventKind::Canceled { task, .. } = &ev.kind
    {
        tx.execute(
            "DELETE FROM landing_flags WHERE task = ?1 AND kind = 'force'",
            params![task.0 as i64],
        )?;
    }
    write_touched(&tx, world, touched)?;
    set_projected(&tx, seq)?;
    tx.commit()?;
    if new_kind {
        kinds.insert(kind.to_string());
    }
    Ok(seq)
}

/// One row of the known-red ledger (the `quarantine` table).
/// One base commit's verdict as stored (#4318).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseVerdictRow {
    pub project: String,
    pub sha: String,
    /// `green`, `red` or `untested`.
    pub state: String,
    /// The parts, reds and tries, as JSON.
    pub body: String,
    /// A check of the commit is going (or was cut off).
    pub checking: bool,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerRow {
    pub suite: String,
    pub test: String,
    pub owner: String,
    pub expires_at: u64,
    pub reason: String,
    /// `owner`, `base` or `exhausted`.
    pub source: String,
    pub fix_task: Option<u64>,
    pub first_base: String,
    pub last_seen_ms: u64,
    pub at: u64,
    pub note: String,
    /// How the test failed when first seen red at the base, normalised; empty when not recorded.
    pub first_error: String,
    /// The project it was seen in; empty on entries from before the column.
    pub project: String,
}

/// How long a base-red ledger entry excuses anything before the owner must renew or fix it.
pub const KNOWN_RED_TTL_MS: u64 = 14 * 86_400_000;

/// What a `fail_regex` parser gives as the message of every failure: it says nothing of how the
/// test failed. Read as an error it made any two reds of one test the same, so a run that broke a
/// base-red test another way was excused. Ledger entries written with it record no error.
pub const NO_MESSAGE: &str = "matched fail_regex";

impl Store {
    /// Open or create the database, migrate it, and bring projections up to
    /// date with the log.
    pub fn open(path: impl AsRef<Path>) -> Result<Store, StoreError> {
        Self::open_with_snapshots(path, snapshot_interval())
    }

    /// `open`, taking a world snapshot every `every` events (0: never, and none is read).
    pub fn open_with_snapshots(path: impl AsRef<Path>, every: u64) -> Result<Store, StoreError> {
        let path = path.as_ref().to_path_buf();
        let mut conn = open_write(&path)?;
        let shared = Arc::new(Shared::default());
        shared
            .probe_interval
            .store(FULL_PROBE_INTERVAL_MS, Ordering::SeqCst);
        shared.replays.fetch_add(1, Ordering::SeqCst);
        let last = last_seq(&conn)?;
        let (world, replayed, newest) = if projected_seq(&conn)? != last {
            // The projections are stale: the log is replayed in full, whatever a snapshot says.
            let w = rebuild(&mut conn)?;
            (w, last, 0)
        } else {
            match snapshot::load(&conn, last).filter(|_| every > 0) {
                Some((seq, w)) => {
                    let (w, n) = replay_from(&conn, w, seq)?;
                    (Arc::new(w), n, seq)
                }
                None => (Arc::new(replay(&conn)?), last, 0),
            }
        };
        let newest = snapshot_if_due(&conn, &world, last, newest, every);
        let reader = ReaderPool::open(&path)?;
        shared.publish(&world);
        let (tx, rx) = channel();
        let writer = std::thread::Builder::new()
            .name("mason-store-writer".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || writer_loop(conn, world, rx, shared, every, newest)
            })
            .expect("spawn writer thread");
        Ok(Store {
            tx,
            replayed,
            reader,
            writer: Some(writer),
            path,
            shared,
        })
    }

    /// Stop syncing the writer's commits to disk. For test worlds only, which are deleted when
    /// their test ends: a commit still survives the process being killed, but not the machine
    /// going down. A live store keeps `synchronous=FULL`.
    pub fn relax_durability(&self) -> Result<(), StoreError> {
        let (rtx, rrx) = channel();
        // Not through `write`: the pragma cannot change inside a transaction.
        self.tx
            .send(Cmd::Write(Box::new(move |c| {
                let _ = rtx.send(c.pragma_update(None, "synchronous", "OFF"));
            })))
            .map_err(|_| StoreError::WriterGone)?;
        Ok(rrx.recv().map_err(|_| StoreError::WriterGone)??)
    }

    /// The writer's `PRAGMA synchronous` (0 off, 2 full).
    pub fn synchronous(&self) -> Result<i64, StoreError> {
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Write(Box::new(move |c| {
                let _ = rtx.send(c.query_row("PRAGMA synchronous", [], |r| r.get(0)));
            })))
            .map_err(|_| StoreError::WriterGone)?;
        Ok(rrx.recv().map_err(|_| StoreError::WriterGone)??)
    }

    /// When a write first failed for want of disk, if none has succeeded since.
    pub fn full_since(&self) -> Option<u64> {
        Some(self.shared.full_since.load(Ordering::SeqCst)).filter(|t| *t > 0)
    }

    /// Cap the database at `pages_over_now` pages beyond its present size on the writer's
    /// connection, so the next growing write fails with SQLITE_FULL exactly as a full disk
    /// does; `None` lifts the cap. Used by tests and the daemon's `MASON_STORE_PAGE_CAP`.
    pub fn cap_pages(&self, pages_over_now: Option<u64>) -> Result<(), StoreError> {
        self.write(move |c| {
            let n = match pages_over_now {
                Some(extra) => {
                    let now: i64 = c.query_row("PRAGMA page_count", [], |r| r.get(0))?;
                    now as u64 + extra
                }
                None => 4_294_967_294,
            };
            c.query_row(&format!("PRAGMA max_page_count = {n}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|_| ())
        })
    }

    /// Change how long a full store goes between probes (tests only).
    pub fn set_full_probe_interval_ms(&self, ms: u64) {
        self.shared.probe_interval.store(ms, Ordering::SeqCst);
    }

    /// How many times the whole log was replayed: once at open, and once per rebuild. For tests.
    pub fn replay_count(&self) -> u64 {
        self.shared.replays.load(Ordering::SeqCst)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How many events this store's start-up reduced to build its world: the whole log, or
    /// only the tail after a snapshot.
    pub fn replayed_events(&self) -> u64 {
        self.replayed
    }

    /// Append an event. Returns once it is durably committed together with
    /// its projection rows. A refused event writes nothing.
    pub fn append(&self, event: Event) -> Result<Appended, StoreError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.append_at(event, now)
    }

    /// `append` with the clock given: `now_ms` decides whether a probe is due while the store
    /// is full. While it is full, only one append per `FULL_PROBE_INTERVAL_MS` is let through;
    /// the rest get `StoreError::Full` at once, without queueing behind the writer.
    pub fn append_at(&self, event: Event, now_ms: u64) -> Result<Appended, StoreError> {
        if self.shared.full_since.load(Ordering::SeqCst) > 0 {
            let last = self.shared.last_probe.load(Ordering::SeqCst);
            let due =
                now_ms.saturating_sub(last) >= self.shared.probe_interval.load(Ordering::SeqCst);
            if !due
                || self
                    .shared
                    .last_probe
                    .compare_exchange(last, now_ms, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
            {
                return Err(StoreError::Full);
            }
        }
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Append(event, now_ms, rtx))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Events with `seq > after`, oldest first. A client resumes from the
    /// last sequence number it saw.
    pub fn read_since(&self, after: u64, limit: usize) -> Result<Vec<StoredEvent>, StoreError> {
        let conn = self.reader.get("read_since");
        read_events(&conn, after, limit)
    }

    /// The `WaitStarted` and `WaitEnded` events at or after `at_ms`, oldest first.
    pub fn wait_events_since(&self, at_ms: u64) -> Result<Vec<Event>, StoreError> {
        let conn = self.reader.get("wait_events_since");
        let mut st = conn.prepare(
            "SELECT at, kind, payload FROM events
             WHERE kind IN ('wait_started', 'wait_ended') AND at >= ?1 ORDER BY seq",
        )?;
        let rows = st.query_map(params![at_ms as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = vec![];
        for row in rows {
            let (at, kind, payload) = row?;
            out.push(Event {
                at: Timestamp(at as u64),
                kind: codec::decode(&kind, &payload).map_err(StoreError::Codec)?,
            });
        }
        Ok(out)
    }

    /// The release outcome and visibility events at or after `at_ms`, oldest first.
    pub fn release_events_since(&self, at_ms: u64) -> Result<Vec<Event>, StoreError> {
        let conn = self.reader.get("release_events_since");
        let mut st = conn.prepare(
            "SELECT at, kind, payload FROM events
             WHERE kind IN ('release_outcome_recorded', 'release_visibility_changed')
               AND at >= ?1 ORDER BY seq",
        )?;
        let rows = st.query_map(params![at_ms as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = vec![];
        for row in rows {
            let (at, kind, payload) = row?;
            out.push(Event {
                at: Timestamp(at as u64),
                kind: codec::decode(&kind, &payload).map_err(StoreError::Codec)?,
            });
        }
        Ok(out)
    }

    pub fn last_seq(&self) -> Result<u64, StoreError> {
        let conn = self.reader.get("last_seq");
        last_seq(&conn)
    }

    /// The current in-memory world, as the writer sees it.
    pub fn world(&self) -> Result<Arc<World>, StoreError> {
        self.shared
            .published
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(StoreError::WriterGone)
    }

    /// How many read connections each set has, how many are in use and who waits.
    pub fn reader_stats(&self) -> ReaderStats {
        self.reader.stats()
    }

    /// Take every shared read connection, as long background reads would (tests). It waits for
    /// those in use.
    #[doc(hidden)]
    pub fn hold_shared_readers(&self) -> HeldReaders<'_> {
        HeldReaders {
            _held: in_background(|| {
                (0..READERS)
                    .map(|_| self.reader.get("hold_shared_readers"))
                    .collect()
            }),
        }
    }

    /// Hold `n` read connections at once and run `f` (tests).
    #[cfg(test)]
    fn with_reader<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        let g = self.reader.get("with_reader");
        f(&g)
    }

    /// Rebuild every projection from the log.
    pub fn rebuild_projections(&self) -> Result<Arc<World>, StoreError> {
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Rebuild(rtx))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Run `f` as a write on the single writer thread and return its result.
    /// For writes that are not events: definitions, overrides, and the like.
    ///
    /// `f` runs in one transaction: committed when it returns `Ok`, rolled back when it
    /// returns `Err`. So `f` must not `BEGIN` one of its own (a `SAVEPOINT` nests), nor run
    /// what SQLite refuses inside a transaction (`VACUUM`). A failure is logged here, with
    /// the caller's location, because many callers drop the result.
    #[track_caller]
    pub fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, StoreError> {
        let at = std::panic::Location::caller();
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Write(Box::new(move |c| {
                let _ = rtx.send(in_transaction(c, f));
            })))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv()
            .map_err(|_| StoreError::WriterGone)?
            .map_err(|e| {
                // A log line only: recording a bug is itself a store write.
                tracing::error!(%at, error = %e, "a store write failed; nothing was written");
                StoreError::from(e)
            })
    }

    /// The build records in the table, oldest first, optionally of one project and train.
    pub fn releases(
        &self,
        project: Option<ProjectId>,
        train: Option<&str>,
    ) -> Result<Vec<BuildRecord>, StoreError> {
        self.read(|c| releases::read_all(c, project, train))
    }

    /// One build record by its id.
    pub fn release(&self, id: ReleaseId) -> Result<Option<BuildRecord>, StoreError> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {} FROM releases WHERE id = ?1", releases::COLUMNS),
                params![id.0 as i64],
                releases::read_record,
            )
            .optional()
        })
    }

    /// Run a read on the read connection.
    pub fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        // The closure's type names the store method that made it.
        let conn = self.reader.get(std::any::type_name_of_val(&f));
        f(&conn).map_err(StoreError::from)
    }

    /// The longest a read connection was held by anyone at or after `since`, holds still going
    /// on included; `None` when no read held one that long ago.
    pub fn longest_hold_since(&self, since: std::time::Instant) -> Option<Hold> {
        self.reader.log.longest_since(since)
    }

    /// The reads that held a connection longer than the limit (5 s), oldest first.
    pub fn long_reads(&self) -> Vec<Hold> {
        self.reader.log.long_reads()
    }

    /// Change the limit past which a read is named in the log (tests).
    #[doc(hidden)]
    pub fn set_long_read_limit(&self, limit: std::time::Duration) {
        self.reader.log.set_long(limit);
    }

    /// Remember a definition by its hash, so a task pinned to it can always find it.
    pub fn put_definition(&self, hash: &str, text: &str, at_ms: u64) -> Result<(), StoreError> {
        let (h, t) = (hash.to_string(), text.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO definitions(hash, text, at) VALUES (?1, ?2, ?3)",
                params![h, t, at_ms as i64],
            )
            .map(|_| ())
        })
    }

    pub fn definition(&self, hash: &str) -> Result<Option<String>, StoreError> {
        self.read(|c| {
            c.query_row(
                "SELECT text FROM definitions WHERE hash = ?1",
                params![hash],
                |r| r.get(0),
            )
            .optional()
        })
    }

    /// Set a runtime override for a project (replacing one for the same key).
    /// It must have an owner and expire in the future.
    pub fn add_override(
        &self,
        project: &str,
        key: &str,
        value: &str,
        owner: &str,
        now_ms: u64,
        expires_at_ms: u64,
    ) -> Result<i64, StoreError> {
        if owner.trim().is_empty() {
            return Err(StoreError::Inconsistent(
                "an override needs an owner".into(),
            ));
        }
        if expires_at_ms <= now_ms {
            return Err(StoreError::Inconsistent(
                "an override must expire in the future".into(),
            ));
        }
        let (p, k, v, o) = (
            project.to_string(),
            key.to_string(),
            value.to_string(),
            owner.to_string(),
        );
        self.write(move |c| {
            c.execute("DELETE FROM overrides WHERE project = ?1 AND key = ?2", params![p, k])?;
            c.execute(
                "INSERT INTO overrides(project, key, value, owner, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![p, k, v, o, now_ms as i64, expires_at_ms as i64],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn remove_override(&self, project: &str, key: &str) -> Result<usize, StoreError> {
        let (p, k) = (project.to_string(), key.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM overrides WHERE project = ?1 AND key = ?2",
                params![p, k],
            )
        })
    }

    /// Overrides still in force at `now_ms`, oldest first.
    pub fn overrides(&self, project: &str, now_ms: u64) -> Result<Vec<OverrideRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, key, value, owner, created_at, expires_at FROM overrides
                 WHERE project = ?1 AND expires_at > ?2 ORDER BY id",
            )?;
            let rows = st.query_map(params![p, now_ms as i64], |r| {
                Ok(OverrideRow {
                    id: r.get(0)?,
                    project: r.get(1)?,
                    key: r.get(2)?,
                    value: r.get(3)?,
                    owner: r.get(4)?,
                    created_at: r.get::<_, i64>(5)? as u64,
                    expires_at: r.get::<_, i64>(6)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Delete overrides that have expired. Returns how many.
    pub fn expire_overrides(&self, now_ms: u64) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM overrides WHERE expires_at <= ?1",
                params![now_ms as i64],
            )
        })
    }

    /// An override for one task only (a model choice, a skip, ...).
    pub fn set_task_override(
        &self,
        task: u64,
        key: &str,
        value: &str,
        owner: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (k, v, o) = (key.to_string(), value.to_string(), owner.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO task_overrides(task, key, value, owner, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![task as i64, k, v, o, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// One override of a task: its value, who set it and when.
    pub fn task_override_row(
        &self,
        task: u64,
        key: &str,
    ) -> Result<Option<(String, String, u64)>, StoreError> {
        let k = key.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT value, owner, created_at FROM task_overrides WHERE task = ?1 AND key = ?2",
            )?;
            let mut rows = st.query_map(params![task as i64, k], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.next().transpose()
        })
    }

    pub fn task_overrides(&self, task: u64) -> Result<Vec<(String, String)>, StoreError> {
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT key, value FROM task_overrides WHERE task = ?1 ORDER BY key")?;
            let rows = st.query_map(params![task as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
    }

    /// [`Self::task_overrides`] of each of `tasks` in one read, by task; a task with none has
    /// no entry.
    #[allow(clippy::type_complexity)]
    pub fn task_overrides_of(
        &self,
        tasks: &[u64],
    ) -> Result<std::collections::HashMap<u64, Vec<(String, String)>>, StoreError> {
        let ids = id_list(tasks);
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT task, key, value FROM task_overrides WHERE task IN ({ids}) \
                 ORDER BY task, key"
            ))?;
            let mut rows = st.query([])?;
            let mut out: std::collections::HashMap<u64, Vec<(String, String)>> = Default::default();
            while let Some(r) = rows.next()? {
                out.entry(r.get::<_, i64>(0)? as u64)
                    .or_default()
                    .push((r.get(1)?, r.get(2)?));
            }
            Ok(out)
        })
    }

    /// Every task's value for one override key (the monitors' "overrides its project" marker).
    pub fn task_overrides_for_key(&self, key: &str) -> Result<Vec<(u64, String)>, StoreError> {
        let k = key.to_string();
        self.read(move |c| {
            let mut st = c.prepare("SELECT task, value FROM task_overrides WHERE key = ?1")?;
            let rows = st.query_map(params![k], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?;
            rows.collect()
        })
    }

    pub fn clear_task_override(&self, task: u64, key: &str) -> Result<usize, StoreError> {
        let k = key.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM task_overrides WHERE task = ?1 AND key = ?2",
                params![task as i64, k],
            )
        })
    }

    // ---- attention and overrides (Stage 10) ----

    #[allow(clippy::too_many_arguments)]
    pub fn record_intervention(
        &self,
        kind: &str,
        task: Option<u64>,
        project: &str,
        who: &str,
        detail: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (k, p, w, d, r) = (
            kind.to_string(),
            project.to_string(),
            who.to_string(),
            detail.to_string(),
            reason.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO interventions(at, kind, task, project, who, detail, reason) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![now_ms as i64, k, task.map(|t| t as i64), p, w, d, r],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// The newest intervention of `kind` on `task` (#2941: the trust reviewer's verdicts).
    pub fn latest_intervention(
        &self,
        kind: &str,
        task: u64,
    ) -> Result<Option<InterventionRow>, StoreError> {
        let kind = kind.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, at, kind, task, project, who, detail, reason FROM interventions WHERE kind = ?1 AND task = ?2 ORDER BY id DESC LIMIT 1",
            )?;
            let mut rows = st.query_map(params![kind, task as i64], |r| {
                Ok(InterventionRow {
                    id: r.get::<_, i64>(0)? as u64,
                    at: r.get::<_, i64>(1)? as u64,
                    kind: r.get(2)?,
                    task: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                    project: r.get(4)?,
                    who: r.get(5)?,
                    detail: r.get(6)?,
                    reason: r.get(7)?,
                })
            })?;
            rows.next().transpose()
        })
    }

    /// Interventions since `since_ms`, oldest first.
    pub fn interventions(&self, since_ms: u64) -> Result<Vec<InterventionRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, at, kind, task, project, who, detail, reason FROM interventions WHERE at >= ?1 ORDER BY id",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok(InterventionRow {
                    id: r.get::<_, i64>(0)? as u64,
                    at: r.get::<_, i64>(1)? as u64,
                    kind: r.get(2)?,
                    task: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                    project: r.get(4)?,
                    who: r.get(5)?,
                    detail: r.get(6)?,
                    reason: r.get(7)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn add_pause(
        &self,
        project: &str,
        mode: &str,
        owner: &str,
        now_ms: u64,
        expires_at_ms: u64,
    ) -> Result<u64, StoreError> {
        let (p, m, o) = (project.to_string(), mode.to_string(), owner.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO pauses(project, mode, owner, created_at, expires_at) VALUES (?1,?2,?3,?4,?5)",
                params![p, m, o, now_ms as i64, expires_at_ms as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// After a project is renamed (`ProjectRenamed`): move every row that names it by text to
    /// the new name, in one transaction. The tables are found from the schema (every table
    /// with a TEXT `project` column), so a table added later is covered. The keys built from
    /// the name move too: `meta` `def:<name>`, `alerts` `paused:<name>:<mode>` and
    /// `schedules.name` `analyst:<name>`. Returns the number of rows changed.
    pub fn rename_project(&self, old: &str, new: &str) -> Result<usize, StoreError> {
        let (old, new) = (old.to_string(), new.to_string());
        self.write(move |c| {
            let quote = |n: &str| format!("\"{}\"", n.replace('"', "\"\""));
            let names: Vec<String> = {
                let mut st = c.prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                )?;
                let rows = st.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let mut changed = 0;
            for n in names {
                let cols: Vec<(String, String)> = {
                    let mut ti = c.prepare(&format!("PRAGMA table_info({})", quote(&n)))?;
                    let rows = ti.query_map([], |r| Ok((r.get(1)?, r.get(2)?)))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                if cols
                    .iter()
                    .any(|(col, ty)| col == "project" && ty.eq_ignore_ascii_case("TEXT"))
                {
                    changed += c.execute(
                        &format!("UPDATE {} SET project = ?2 WHERE project = ?1", quote(&n)),
                        params![old, new],
                    )?;
                }
            }
            changed += c.execute(
                "UPDATE meta SET key = ?2 WHERE key = ?1",
                params![format!("def:{old}"), format!("def:{new}")],
            )?;
            let (po, pn) = (format!("paused:{old}:"), format!("paused:{new}:"));
            changed += c.execute(
                "UPDATE alerts SET key = ?2 || substr(key, length(?1) + 1) WHERE substr(key, 1, length(?1)) = ?1",
                params![po, pn],
            )?;
            changed += c.execute(
                "UPDATE meta SET key = ?2 WHERE key = ?1",
                params![landing_pause_ended_key(&old), landing_pause_ended_key(&new)],
            )?;
            changed += c.execute(
                "UPDATE schedules SET name = ?2 WHERE name = ?1",
                params![format!("analyst:{old}"), format!("analyst:{new}")],
            )?;
            Ok(changed)
        })
    }

    /// Lift pauses: those of `project` (empty: the global ones) in `mode`
    /// (empty: any). Returns how many.
    pub fn remove_pauses(
        &self,
        project: &str,
        mode: &str,
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        Ok(self.take_pauses(project, mode, now_ms)?.len())
    }

    /// When the last lifted pause that held `project`'s landing ended (empty: a global pause),
    /// 0 if none was. An expired pause that was never lifted is still a row of `pauses`.
    pub fn landing_pause_ended(&self, project: &str) -> Result<u64, StoreError> {
        Ok(self
            .meta(&landing_pause_ended_key(project))?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// As `remove_pauses`, but returns the rows it removed (oldest first), expired ones
    /// included, so the caller can record what was lifted.
    pub fn take_pauses(
        &self,
        project: &str,
        mode: &str,
        now_ms: u64,
    ) -> Result<Vec<PauseRow>, StoreError> {
        let (p, m) = (project.to_string(), mode.to_string());
        self.write(move |c| {
            let mut st = c.prepare(
                "DELETE FROM pauses WHERE project = ?1 AND (?2 = '' OR mode = ?2)
                 RETURNING id, project, mode, owner, created_at, expires_at",
            )?;
            let rows = st.query_map(params![p, m], pause_row)?;
            let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            // RETURNING promises no order.
            rows.sort_by_key(|r| r.id);
            note_landing_pause_end(c, &rows, now_ms)?;
            Ok(rows)
        })
    }

    /// Lift the pauses of `project` in `mode` that `owner` made. Returns how many.
    pub fn remove_pauses_of(
        &self,
        project: &str,
        mode: &str,
        owner: &str,
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        let (p, m, o) = (project.to_string(), mode.to_string(), owner.to_string());
        self.write(move |c| {
            let mut st = c.prepare(
                "DELETE FROM pauses WHERE project = ?1 AND mode = ?2 AND owner = ?3
                 RETURNING id, project, mode, owner, created_at, expires_at",
            )?;
            let rows = st.query_map(params![p, m, o], pause_row)?;
            let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            note_landing_pause_end(c, &rows, now_ms)?;
            Ok(rows.len())
        })
    }

    /// Pauses still in force at `now_ms`.
    pub fn pauses(&self, now_ms: u64) -> Result<Vec<PauseRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, mode, owner, created_at, expires_at FROM pauses WHERE expires_at > ?1 ORDER BY id",
            )?;
            let rows = st.query_map(params![now_ms as i64], pause_row)?;
            rows.collect()
        })
    }

    /// Make the alert table match the conditions that are true now: raise the
    /// new ones, keep the ones still true, clear the ones that went away.
    /// `now` is `(key, kind, text)`. Returns `(raised, cleared)` keys.
    #[allow(clippy::type_complexity)]
    pub fn sync_alerts(
        &self,
        now: &[(String, String, String)],
        now_ms: u64,
    ) -> Result<(Vec<String>, Vec<String>), StoreError> {
        self.sync_alerts_since(now, now_ms, &[])
    }

    /// As `sync_alerts`, but an alert raised here starts at the time given for its key in
    /// `since` (one the daemon already held in memory while the store refused writes), so what
    /// was already announced under that time stays the same alert.
    pub fn sync_alerts_since(
        &self,
        now: &[(String, String, String)],
        now_ms: u64,
        since: &[(String, u64)],
    ) -> Result<(Vec<String>, Vec<String>), StoreError> {
        let now = now.to_vec();
        let since = since.to_vec();
        self.write(move |c| {
            let mut raised = vec![];
            let mut cleared = vec![];
            let active: Vec<String> = {
                let mut st = c.prepare("SELECT key FROM alerts WHERE cleared_at IS NULL")?;
                let rows = st.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect::<Result<_, _>>()?
            };
            for (key, kind, text) in &now {
                if active.contains(key) {
                    c.execute("UPDATE alerts SET text = ?2 WHERE key = ?1", params![key, text])?;
                } else {
                    c.execute(
                        "INSERT OR REPLACE INTO alerts(key, kind, text, since, cleared_at) VALUES (?1,?2,?3,?4,NULL)",
                        params![
                            key,
                            kind,
                            text,
                            since
                                .iter()
                                .find(|(k, _)| k == key)
                                .map_or(now_ms, |(_, t)| *t) as i64
                        ],
                    )?;
                    raised.push(key.clone());
                }
            }
            for key in active {
                if !now.iter().any(|(k, _, _)| *k == key) {
                    c.execute(
                        "UPDATE alerts SET cleared_at = ?2 WHERE key = ?1",
                        params![key, now_ms as i64],
                    )?;
                    cleared.push(key);
                }
            }
            Ok((raised, cleared))
        })
    }

    /// Set the command of each live alert named (and empty it on the other live ones).
    pub fn set_alert_commands(&self, commands: &[(String, String)]) -> Result<(), StoreError> {
        let commands = commands.to_vec();
        self.write(move |c| {
            let live: Vec<(String, String)> = {
                let mut st =
                    c.prepare("SELECT key, command FROM alerts WHERE cleared_at IS NULL")?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<Result<_, _>>()?
            };
            for (key, old) in live {
                let want = commands
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map_or("", |(_, v)| v.as_str());
                if old != want {
                    c.execute(
                        "UPDATE alerts SET command = ?2 WHERE key = ?1",
                        params![key, want],
                    )?;
                }
            }
            Ok(())
        })
    }

    pub fn alerts(&self, active_only: bool) -> Result<Vec<AlertRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT key, kind, text, since, cleared_at, acked_at, reminded_at, command FROM alerts WHERE (?1 = 0 OR cleared_at IS NULL) ORDER BY since, key",
            )?;
            let rows = st.query_map(params![i64::from(active_only)], |r| {
                Ok(AlertRow {
                    key: r.get(0)?,
                    kind: r.get(1)?,
                    text: r.get(2)?,
                    since: r.get::<_, i64>(3)? as u64,
                    cleared_at: r.get::<_, Option<i64>>(4)?.map(|t| t as u64),
                    acked_at: r.get::<_, Option<i64>>(5)?.map(|t| t as u64),
                    reminded_at: r.get::<_, Option<i64>>(6)?.map(|t| t as u64),
                    command: r.get(7)?,
                })
            })?;
            rows.collect()
        })
    }

    // ---- the testing system's memory (Stage 9) ----

    /// Remember a green result for this exact tree and suite.
    pub fn put_evidence(
        &self,
        tree: &str,
        suite: &str,
        executed: usize,
        passed: usize,
        task: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (t, s) = (tree.to_string(), suite.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO evidence(tree, suite, executed, passed, at, task) VALUES (?1,?2,?3,?4,?5,?6)",
                params![t, s, executed as i64, passed as i64, now_ms as i64, task as i64],
            )
            .map(|_| ())
        })
    }

    /// Remember that `task` saw `suite` (defined as `def_hash`) green on `tree`, in step run
    /// `step_run`. Kept for the whole task so a later round can reuse it (#677).
    #[allow(clippy::too_many_arguments)]
    pub fn put_task_green(
        &self,
        task: u64,
        suite: &str,
        def_hash: &str,
        tree: &str,
        step_run: u64,
        executed: usize,
        passed: usize,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, h, t) = (suite.to_string(), def_hash.to_string(), tree.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO task_greens(task, suite, def_hash, tree, step_run, executed, passed, at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![task as i64, s, h, t, step_run as i64, executed as i64, passed as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The task's earlier greens of this suite with this definition hash, newest first:
    /// `(tree, step_run, executed, passed)`.
    pub fn task_greens(
        &self,
        task: u64,
        suite: &str,
        def_hash: &str,
    ) -> Result<Vec<(String, u64, usize, usize)>, StoreError> {
        let (s, h) = (suite.to_string(), def_hash.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT tree, step_run, executed, passed FROM task_greens WHERE task = ?1 AND suite = ?2 AND def_hash = ?3 ORDER BY at DESC, rowid DESC",
            )?;
            let rows = st.query_map(params![task as i64, s, h], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as usize,
                    r.get::<_, i64>(3)? as usize,
                ))
            })?;
            rows.collect()
        })
    }

    /// The whole test step of `task` went green on `tree` in step run `step_run` (#1289). The
    /// reds recorded since the earlier green are cleared: this green covers them.
    pub fn put_task_step_green(
        &self,
        task: u64,
        tree: &str,
        base: &str,
        step_run: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (t, b) = (tree.to_string(), base.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO task_step_greens(task, tree, base, step_run, at) VALUES (?1,?2,?3,?4,?5)",
                params![task as i64, t, b, step_run as i64, now_ms as i64],
            )?;
            c.execute("DELETE FROM task_step_reds WHERE task = ?1", params![task as i64])
                .map(|_| ())
        })
    }

    /// Forget the task's last green test step: its next one is judged from the start.
    pub fn clear_task_step_green(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM task_step_greens WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// The tree and step run of the task's last green test step.
    pub fn last_task_step_green(&self, task: u64) -> Result<Option<(String, u64)>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT tree, step_run FROM task_step_greens WHERE task = ?1",
                params![task as i64],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)),
            )
            .optional()
        })
    }

    /// The merge base the task's last green test step ran against; empty when not recorded.
    pub fn last_task_step_green_base(&self, task: u64) -> Result<Option<String>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT base FROM task_step_greens WHERE task = ?1",
                params![task as i64],
                |r| r.get::<_, String>(0),
            )
            .optional()
        })
    }

    /// Take back `suite`'s green on `tree`: something found after the run says it proves
    /// nothing (a flaky new test), so no later round or task may reuse it.
    pub fn forget_suite_green(&self, task: u64, tree: &str, suite: &str) -> Result<(), StoreError> {
        let (t, s) = (tree.to_string(), suite.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM evidence WHERE tree = ?1 AND suite = ?2",
                params![t, s],
            )?;
            c.execute(
                "DELETE FROM task_greens WHERE task = ?1 AND suite = ?2 AND tree = ?3",
                params![task as i64, s, t],
            )
            .map(|_| ())
        })
    }

    /// Record one suite round of a test step (s1462). A retried round replaces its row.
    pub fn put_round_phase(&self, r: &RoundPhase) -> Result<(), StoreError> {
        let r = r.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO round_phases(project, task, suite, round, phase1_ms, \
                 red_first, saved_ms, first_red_ms, at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    r.project,
                    r.task as i64,
                    r.suite,
                    r.round as i64,
                    r.phase1_ms.map(|v| v as i64),
                    r.red_first,
                    r.saved_ms.map(|v| v as i64),
                    r.first_red_ms.map(|v| v as i64),
                    r.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    /// Record one phase of a suite in a test-step run (#1587). The same phase started at the
    /// same time replaces its row.
    pub fn put_step_phase(&self, p: &StepPhase) -> Result<(), StoreError> {
        let p = p.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO step_phases(task, run, suite, phase, start_ms, end_ms, \
                 granted, wanted) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    p.task as i64,
                    p.run as i64,
                    p.suite,
                    p.phase,
                    p.start_ms as i64,
                    p.end_ms as i64,
                    p.granted.map(i64::from),
                    p.wanted.map(i64::from)
                ],
            )
            .map(|_| ())
        })
    }

    /// The phases recorded for `task`'s test steps, oldest first.
    pub fn step_phases(&self, task: u64) -> Result<Vec<StepPhase>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT task, run, suite, phase, start_ms, end_ms, granted, wanted \
                 FROM step_phases WHERE task = ?1 ORDER BY run, start_ms, suite, end_ms",
            )?;
            let rows = st.query_map(params![task as i64], |r| {
                Ok(StepPhase {
                    task: r.get::<_, i64>(0)? as u64,
                    run: r.get::<_, i64>(1)? as u64,
                    suite: r.get(2)?,
                    phase: r.get(3)?,
                    start_ms: r.get::<_, i64>(4)?.max(0) as u64,
                    end_ms: r.get::<_, i64>(5)?.max(0) as u64,
                    granted: r.get::<_, Option<i64>>(6)?.map(|v| v.max(0) as u32),
                    wanted: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u32),
                })
            })?;
            rows.collect()
        })
    }

    /// The suite rounds recorded since `since_ms`, oldest first.
    pub fn round_phases_since(&self, since_ms: u64) -> Result<Vec<RoundPhase>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, task, suite, round, phase1_ms, red_first, saved_ms, \
                 first_red_ms, at_ms FROM round_phases WHERE at_ms >= ?1 \
                 ORDER BY at_ms, task, suite, round",
            )?;
            let ms = |v: Option<i64>| v.map(|v| v.max(0) as u64);
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok(RoundPhase {
                    project: r.get(0)?,
                    task: r.get::<_, i64>(1)? as u64,
                    suite: r.get(2)?,
                    round: r.get::<_, i64>(3)? as u64,
                    phase1_ms: ms(r.get(4)?),
                    red_first: r.get(5)?,
                    saved_ms: ms(r.get(6)?),
                    first_red_ms: ms(r.get(7)?),
                    at_ms: r.get::<_, i64>(8)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// `suite` was red in a round of `task`'s test step, with these failing tests (#1289).
    pub fn put_task_step_red(
        &self,
        task: u64,
        suite: &str,
        tests: &[String],
    ) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), tests.join("\n"));
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO task_step_reds(task, suite, tests) VALUES (?1,?2,?3)",
                params![task as i64, s, t],
            )
            .map(|_| ())
        })
    }

    /// Forget the suites recorded red for `task`: it landed or was canceled, so no test step
    /// will read them.
    /// Forget the red of one suite of `task`.
    pub fn clear_task_step_red(&self, task: u64, suite: &str) -> Result<(), StoreError> {
        let suite = suite.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM task_step_reds WHERE task = ?1 AND suite = ?2",
                params![task as i64, suite],
            )
            .map(|_| ())
        })
    }

    pub fn clear_task_step_reds(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM task_step_reds WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// The suites that were red since the task's last green test step, with the failing tests.
    pub fn task_step_reds(&self, task: u64) -> Result<Vec<(String, Vec<String>)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, tests FROM task_step_reds WHERE task = ?1 ORDER BY suite",
            )?;
            let rows = st.query_map(params![task as i64], |r| {
                let t: String = r.get(1)?;
                Ok((
                    r.get::<_, String>(0)?,
                    t.lines()
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect(),
                ))
            })?;
            rows.collect()
        })
    }

    /// `(executed, passed, task)` if this tree already passed this suite.
    /// How long one finished build or run of a suite took (s385). The last ten are kept per
    /// project, suite and phase (`build` or `run`).
    pub fn record_suite_time(
        &self,
        project: &str,
        suite: &str,
        phase: &str,
        ms: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, ph) = (project.to_string(), suite.to_string(), phase.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO suite_times(project, suite, phase, ms, at_ms) VALUES (?1,?2,?3,?4,?5)",
                params![p, s, ph, ms as i64, now_ms as i64],
            )?;
            // Task 2268: kept as a timing sample too, past the ten kept here.
            timings::insert_sample(c, now_ms, &p, "suite_phase", &format!("{s}/{ph}"), ms)?;
            c.execute(
                "DELETE FROM suite_times WHERE project = ?1 AND suite = ?2 AND phase = ?3 AND rowid NOT IN \
                 (SELECT rowid FROM suite_times WHERE project = ?1 AND suite = ?2 AND phase = ?3 \
                  ORDER BY at_ms DESC LIMIT 10)",
                params![p, s, ph],
            )?;
            Ok(())
        })
    }

    /// One finished run of `suite` on `host` (a node's name or `github`): how long it took, how
    /// long it waited for a runner, and whether it was cut off at its limit (then `ms` is the
    /// limit). The last ten per project, suite and host are kept (#2029).
    #[allow(clippy::too_many_arguments)]
    pub fn record_placement_time(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        ms: u64,
        wait_ms: u64,
        hit: bool,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO placement_times(project, suite, host, ms, wait_ms, hit, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![p, s, h, ms as i64, wait_ms as i64, hit as i64, now_ms as i64],
            )?;
            // Task 2268: the run time per suite and host, and GitHub's pickup delay.
            timings::insert_sample(c, now_ms, &p, "suite_run", &format!("{s}@{h}"), ms)?;
            if h == "github" {
                timings::insert_sample(c, now_ms, &p, "pickup", &s, wait_ms)?;
            }
            c.execute(
                "DELETE FROM placement_times WHERE project = ?1 AND suite = ?2 AND host = ?3 AND rowid NOT IN \
                 (SELECT rowid FROM placement_times WHERE project = ?1 AND suite = ?2 AND host = ?3 \
                  ORDER BY at_ms DESC, rowid DESC LIMIT 10)",
                params![p, s, h],
            )?;
            Ok(())
        })
    }

    /// How one run of `suite` on `host` ended (#3877): `outcome` 0 green, 1 red then passed on
    /// rerun, 2 red. `first` is false for a rerun, bisect half or base run. The newest
    /// [`FIRST_RUNS_KEPT`] of each kind are kept per project, suite and host.
    pub fn record_first_run(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        outcome: u8,
        first: bool,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO first_runs(project, suite, host, outcome, first, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![p, s, h, i64::from(outcome), i64::from(first), now_ms as i64],
            )?;
            c.execute(
                "DELETE FROM first_runs WHERE project = ?1 AND suite = ?2 AND host = ?3 \
                 AND first = ?4 AND rowid NOT IN (SELECT rowid FROM first_runs \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 AND first = ?4 \
                 ORDER BY at_ms DESC, rowid DESC LIMIT ?5)",
                params![p, s, h, i64::from(first), FIRST_RUNS_KEPT],
            )?;
            Ok(())
        })
    }

    /// The kept runs of `suite` on `host` as `(outcome, first, at_ms)`, newest first (#3877).
    pub fn first_runs(
        &self,
        project: &str,
        suite: &str,
        host: &str,
    ) -> Result<Vec<(u8, bool, u64)>, StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT outcome, first, at_ms FROM first_runs \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 ORDER BY at_ms DESC, rowid DESC",
            )?;
            let rows = st.query_map(params![p, s, h], |r| {
                Ok((
                    r.get::<_, i64>(0)?.clamp(0, 2) as u8,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// The `(project, suite, host)` of every first run kept (#3877).
    pub fn first_run_keys(&self) -> Result<Vec<(String, String, String)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT DISTINCT project, suite, host FROM first_runs WHERE first = 1 \
                 ORDER BY project, suite, host",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect()
        })
    }

    /// [`Store::record_placement_time`] with the number of tests the run picked (0: the whole
    /// suite, or not known) (#3010).
    #[allow(clippy::too_many_arguments)]
    pub fn record_placement_picked(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        ms: u64,
        wait_ms: u64,
        hit: bool,
        picked: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.record_placement_time(project, suite, host, ms, wait_ms, hit, now_ms)?;
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE placement_times SET picked = ?4 WHERE rowid = (SELECT rowid FROM placement_times \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 ORDER BY at_ms DESC, rowid DESC LIMIT 1)",
                params![p, s, h, picked as i64],
            )
            .map(|_| ())
        })
    }

    /// Like [`Store::placement_times`], with the picked count last: `(ms, wait_ms, hit, at_ms,
    /// picked)` (#3010).
    pub fn placement_runs(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        since_ms: u64,
    ) -> Result<Vec<PlacementRun>, StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT ms, wait_ms, hit, at_ms, picked FROM placement_times \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 AND at_ms >= ?4 \
                 ORDER BY at_ms DESC, rowid DESC LIMIT 10",
            )?;
            let rows = st.query_map(params![p, s, h, since_ms as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?.max(0) as u64,
                    r.get::<_, i64>(1)?.max(0) as u64,
                    r.get::<_, i64>(2)? != 0,
                    r.get::<_, i64>(3)?.max(0) as u64,
                    r.get::<_, i64>(4)?.max(0) as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// Set the load a host's newest run of `suite` started under: GitHub units in use and the
    /// host's jobs (#3144).
    pub fn record_placement_load(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        gha: u64,
        jobs: u64,
    ) -> Result<(), StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE placement_times SET load_gha = ?4, load_jobs = ?5 WHERE rowid = (SELECT rowid \
                 FROM placement_times WHERE project = ?1 AND suite = ?2 AND host = ?3 \
                 ORDER BY at_ms DESC, rowid DESC LIMIT 1)",
                params![p, s, h, gha as i64, jobs as i64],
            )
            .map(|_| ())
        })
    }

    /// The runs of [`Store::placement_runs`] with the load each started under, as `(ms, hit,
    /// picked, load_gha, load_jobs)`, newest first (#3144).
    pub fn placement_loads(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        since_ms: u64,
    ) -> Result<Vec<PlacementLoad>, StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT ms, hit, picked, load_gha, load_jobs FROM placement_times \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 AND at_ms >= ?4 \
                 ORDER BY at_ms DESC, rowid DESC LIMIT 10",
            )?;
            let rows = st.query_map(params![p, s, h, since_ms as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?.max(0) as u64,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, i64>(2)?.max(0) as u64,
                    r.get::<_, i64>(3)?.max(0) as u64,
                    r.get::<_, i64>(4)?.max(0) as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// Keep a batch's first estimate of when it lands if green: the first one wins (#3010).
    pub fn put_batch_eta_first(
        &self,
        batch: u64,
        at_ms: u64,
        finish_ms: u64,
    ) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO batch_eta(batch, at_ms, finish_ms) VALUES (?1,?2,?3)",
                params![batch as i64, at_ms as i64, finish_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The first green estimate of each of the project's newest finished batches next to the
    /// actual finish, newest first, as `(batch, estimated_finish_ms, actual_finish_ms, landed)`
    /// (#3010). `project` empty: all projects.
    pub fn batch_eta_errors(
        &self,
        project: &str,
        limit: u32,
    ) -> Result<Vec<(u64, u64, u64, bool)>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT e.batch, e.finish_ms, b.finished_at, b.phase = 'landed' FROM batch_eta e \
                 JOIN batches b ON b.id = e.batch \
                 WHERE b.finished_at IS NOT NULL AND (?1 = '' OR b.project = ?1) \
                 ORDER BY e.batch DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![p, limit], |r| {
                Ok((
                    r.get::<_, i64>(0)?.max(0) as u64,
                    r.get::<_, i64>(1)?.max(0) as u64,
                    r.get::<_, i64>(2)?.max(0) as u64,
                    r.get::<_, i64>(3)? != 0,
                ))
            })?;
            rows.collect()
        })
    }

    /// The recorded runs of `suite` on `host` not older than `since_ms`, newest first, as
    /// `(ms, wait_ms, hit, at_ms)`.
    pub fn placement_times(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        since_ms: u64,
    ) -> Result<Vec<(u64, u64, bool, u64)>, StoreError> {
        let (p, s, h) = (project.to_string(), suite.to_string(), host.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT ms, wait_ms, hit, at_ms FROM placement_times \
                 WHERE project = ?1 AND suite = ?2 AND host = ?3 AND at_ms >= ?4 \
                 ORDER BY at_ms DESC, rowid DESC LIMIT 10",
            )?;
            let rows = st.query_map(params![p, s, h, since_ms as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?.max(0) as u64,
                    r.get::<_, i64>(1)?.max(0) as u64,
                    r.get::<_, i64>(2)? != 0,
                    r.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// Record the wall time of one post-landing re-run of a suite's known-red tests, and the
    /// test-wait floor it ran under (task 1380).
    pub fn record_ledger_run(
        &self,
        project: &str,
        task: u64,
        suite: &str,
        ms: u64,
        floor_s: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO ledger_runs(project, task, suite, ms, floor_s, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![p, task as i64, s, ms as i64, floor_s as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The `~ledger` re-runs recorded at or after `from_ms`, oldest first.
    pub fn ledger_runs_since(&self, from_ms: u64) -> Result<Vec<LedgerRun>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, task, suite, ms, floor_s, at_ms FROM ledger_runs \
                 WHERE at_ms >= ?1 ORDER BY at_ms, id",
            )?;
            let rows = st.query_map(params![from_ms as i64], |r| {
                Ok(LedgerRun {
                    project: r.get(0)?,
                    task: r.get::<_, i64>(1)? as u64,
                    suite: r.get(2)?,
                    ms: r.get::<_, i64>(3)? as u64,
                    floor_s: r.get::<_, i64>(4)? as u64,
                    at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Record how long each test of a finished run took (s634). The last [`TEST_TIME_RUNS`]
    /// are kept per project, suite, test and host (#2903), so runs on one host never push out
    /// another's; `times` is `(test, ms)`. `host` is `github`, a node's id or `local`.
    pub fn record_test_times(
        &self,
        project: &str,
        suite: &str,
        host: &str,
        times: &[(String, u64)],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        if times.is_empty() {
            return Ok(());
        }
        let (p, s, t, h) = (
            project.to_string(),
            suite.to_string(),
            times.to_vec(),
            host.to_string(),
        );
        self.write(move |c| {
            let mut ins = c.prepare(
                "INSERT INTO test_times(project, suite, test, ms, at_ms, host) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for (name, ms) in &t {
                ins.execute(params![p, s, name, *ms as i64, now_ms as i64, h])?;
            }
            c.execute(
                "DELETE FROM test_times WHERE project = ?1 AND suite = ?2 AND rowid NOT IN \
                 (SELECT rowid FROM (SELECT rowid, ROW_NUMBER() OVER \
                   (PARTITION BY test, host ORDER BY at_ms DESC, rowid DESC) AS n \
                   FROM test_times WHERE project = ?1 AND suite = ?2) WHERE n <= ?3)",
                params![p, s, TEST_TIME_RUNS as i64],
            )?;
            Ok(())
        })
    }

    /// The mean kept time of each test of a suite, over every host but `wait:` ones, and when
    /// it was last recorded: `(test, mean_ms, at_ms)` (test groups). Only rows from the 14 days
    /// before the test's newest one count, so a host that no longer runs it does not hold it in
    /// its old group.
    pub fn test_means(
        &self,
        project: &str,
        suite: &str,
    ) -> Result<Vec<(String, f64, u64)>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT test, AVG(ms), MAX(at_ms) FROM ( \
                   SELECT test, ms, at_ms, MAX(at_ms) OVER (PARTITION BY test) AS newest \
                   FROM test_times \
                   WHERE project = ?1 AND suite = ?2 AND substr(host, 1, 5) != 'wait:') \
                 WHERE at_ms >= newest - 1209600000 \
                 GROUP BY test ORDER BY test",
            )?;
            let rows = st.query_map(params![p, s], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?.max(0) as u64))
            })?;
            rows.collect()
        })
    }

    /// The suites of a project that have recorded test times.
    pub fn timed_suites(&self, project: &str) -> Result<Vec<String>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT DISTINCT suite FROM test_times WHERE project = ?1 ORDER BY suite",
            )?;
            let rows = st.query_map(params![p], |r| r.get(0))?;
            rows.collect()
        })
    }

    /// The stored test groups of a project, of one suite or of all.
    pub fn test_group_rows(
        &self,
        project: &str,
        suite: Option<&str>,
    ) -> Result<Vec<TestGroupRow>, StoreError> {
        let (p, s) = (project.to_string(), suite.map(str::to_string));
        self.read(move |c| {
            // `suite` in its own branch, so that the primary key serves it.
            let filter = if s.is_some() { " AND suite = ?2" } else { "" };
            let mut st = c.prepare(&format!(
                "SELECT suite, test, grp, mean_ms, since_ms, seen_ms FROM test_group \
                 WHERE project = ?1{filter} ORDER BY suite, test"
            ))?;
            let read = |r: &rusqlite::Row| {
                Ok(TestGroupRow {
                    suite: r.get(0)?,
                    test: r.get(1)?,
                    group: r.get(2)?,
                    mean_ms: r.get(3)?,
                    since_ms: r.get::<_, i64>(4)?.max(0) as u64,
                    seen_ms: r.get::<_, i64>(5)?.max(0) as u64,
                })
            };
            let rows = match &s {
                Some(s) => st.query_map(params![p, s], read)?,
                None => st.query_map(params![p], read)?,
            };
            rows.collect()
        })
    }

    /// Write the changed rows of one suite and drop the tests in `gone`, in one transaction.
    pub fn write_test_groups(
        &self,
        project: &str,
        suite: &str,
        changed: Vec<TestGroupRow>,
        gone: Vec<String>,
    ) -> Result<(), StoreError> {
        if changed.is_empty() && gone.is_empty() {
            return Ok(());
        }
        let (p, s) = (project.to_string(), suite.to_string());
        self.write(move |c| {
            let mut ins = c.prepare(
                "INSERT OR REPLACE INTO test_group(project, suite, test, grp, mean_ms, since_ms, \
                 seen_ms) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for r in &changed {
                ins.execute(params![
                    p,
                    s,
                    r.test,
                    r.group,
                    r.mean_ms,
                    r.since_ms as i64,
                    r.seen_ms as i64
                ])?;
            }
            let mut del = c.prepare(
                "DELETE FROM test_group WHERE project = ?1 AND suite = ?2 AND test = ?3",
            )?;
            for t in &gone {
                del.execute(params![p, s, t])?;
            }
            Ok(())
        })
    }

    /// The borders the project's tests were last sorted by.
    pub fn test_group_borders(&self, project: &str) -> Result<Option<String>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT borders FROM test_group_borders WHERE project = ?1",
                params![p],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn set_test_group_borders(&self, project: &str, borders: &str) -> Result<(), StoreError> {
        let (p, b) = (project.to_string(), borders.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO test_group_borders(project, borders) VALUES (?1,?2)",
                params![p, b],
            )?;
            Ok(())
        })
    }

    /// Forget a project's groups (it has none any more).
    pub fn clear_test_groups(&self, project: &str) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute("DELETE FROM test_group WHERE project = ?1", params![p])?;
            c.execute(
                "DELETE FROM test_group_borders WHERE project = ?1",
                params![p],
            )?;
            Ok(())
        })
    }

    /// Record how long each test executable of a finished run took (s649): `(target, ms)`. The
    /// last [`TEST_TIME_RUNS`] are kept per project, suite and target.
    pub fn record_target_times(
        &self,
        project: &str,
        suite: &str,
        times: &[(String, u64)],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        if times.is_empty() {
            return Ok(());
        }
        let (p, s, t) = (project.to_string(), suite.to_string(), times.to_vec());
        self.write(move |c| {
            let mut ins = c.prepare(
                "INSERT INTO target_times(project, suite, target, ms, at_ms) VALUES (?1,?2,?3,?4,?5)",
            )?;
            for (name, ms) in &t {
                ins.execute(params![p, s, name, *ms as i64, now_ms as i64])?;
            }
            c.execute(
                "DELETE FROM target_times WHERE project = ?1 AND suite = ?2 AND rowid NOT IN \
                 (SELECT rowid FROM (SELECT rowid, ROW_NUMBER() OVER \
                   (PARTITION BY target ORDER BY at_ms DESC, rowid DESC) AS n \
                   FROM target_times WHERE project = ?1 AND suite = ?2) WHERE n <= ?3)",
                params![p, s, TEST_TIME_RUNS as i64],
            )?;
            Ok(())
        })
    }

    /// Passed tests of a run the daemon ran itself from a snapshot (#2871): one row per test for
    /// this project, suite definition, tree and host kind (`github` or `node`). Rows older than
    /// [`TEST_GREEN_KEEP_MS`] are pruned here.
    #[allow(clippy::too_many_arguments)]
    pub fn put_test_greens(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
        names: &[String],
        task: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, d, t, h, n) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            host_kind.to_string(),
            names.to_vec(),
        );
        self.write(move |c| {
            if !n.is_empty() {
                put_greens(c, [&p, &d, &t, &h], &n, task, now_ms)?;
            }
            let cut = now_ms.saturating_sub(TEST_GREEN_KEEP_MS) as i64;
            c.execute("DELETE FROM test_greens WHERE at_ms < ?1", params![cut])?;
            // An id whose newest green is past the cut has none left.
            c.execute(
                "DELETE FROM test_green_keys WHERE last_ms < ?1",
                params![cut],
            )?;
            c.execute(
                "DELETE FROM test_green_names WHERE last_ms < ?1",
                params![cut],
            )?;
            c.execute("DELETE FROM test_reds WHERE at_ms < ?1", params![cut])?;
            c.execute("DELETE FROM test_green_runs WHERE at_ms < ?1", params![cut])?;
            Ok(())
        })
    }

    /// Tests seen red (failed, or flaky) on this tree under this suite definition, on any host.
    /// A red wins over every green of the same test and tree, whenever it was recorded.
    pub fn put_test_reds(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        names: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        if names.is_empty() {
            return Ok(());
        }
        let (p, d, t, n) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            names.to_vec(),
        );
        self.write(move |c| {
            let mut ins = c.prepare(
                "INSERT INTO test_reds(project, def_hash, tree, test, at_ms) \
                 VALUES (?1,?2,?3,?4,?5) \
                 ON CONFLICT(project, def_hash, tree, test) DO UPDATE SET at_ms = excluded.at_ms",
            )?;
            for name in &n {
                ins.execute(params![p, d, t, name, now_ms as i64])?;
            }
            Ok(())
        })
    }

    /// Forget the green rows of `names` under this key: a later run of the same tree saw them
    /// fail.
    pub fn drop_test_greens(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
        names: &[String],
    ) -> Result<(), StoreError> {
        let (p, d, t, h, n) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            host_kind.to_string(),
            names.to_vec(),
        );
        self.write(move |c| {
            let mut del = c.prepare(
                "DELETE FROM test_greens WHERE key_id = (SELECT id FROM test_green_keys \
                 WHERE project = ?1 AND def_hash = ?2 AND tree = ?3 AND host_kind = ?4) \
                 AND name_id = (SELECT id FROM test_green_names WHERE name = ?5)",
            )?;
            for name in &n {
                del.execute(params![p, d, t, h, name])?;
            }
            Ok(())
        })
    }

    /// The names among `names` with a green row for this key and no red row for the tree.
    pub fn credited(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
        names: &[String],
    ) -> Result<std::collections::BTreeSet<String>, StoreError> {
        let want: std::collections::BTreeSet<&String> = names.iter().collect();
        Ok(self
            .credited_all(project, def_hash, tree, host_kind)?
            .into_iter()
            .filter(|n| want.contains(n))
            .collect())
    }

    /// Every name with a green row for this key and no red row for the tree.
    pub fn credited_all(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
    ) -> Result<std::collections::BTreeSet<String>, StoreError> {
        let (p, d, t, h) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            host_kind.to_string(),
        );
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT n.name FROM test_green_keys k \
                 CROSS JOIN test_greens g ON g.key_id = k.id \
                 CROSS JOIN test_green_names n ON n.id = g.name_id \
                 WHERE k.project = ?1 AND k.def_hash = ?2 AND k.tree = ?3 AND k.host_kind = ?4 \
                 AND NOT EXISTS (SELECT 1 FROM test_reds r WHERE r.project = k.project \
                   AND r.def_hash = k.def_hash AND r.tree = k.tree AND r.test = n.name)",
            )?;
            let rows = q.query_map(params![p, d, t, h], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// The trees (newest first, at most `limit`) with a green row for this project, suite
    /// definition and host kind.
    pub fn green_trees(
        &self,
        project: &str,
        def_hash: &str,
        host_kind: &str,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        let (p, d, h) = (
            project.to_string(),
            def_hash.to_string(),
            host_kind.to_string(),
        );
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT tree FROM test_green_keys \
                 WHERE project = ?1 AND def_hash = ?2 AND host_kind = ?3 \
                 ORDER BY last_ms DESC, tree LIMIT ?4",
            )?;
            let rows = q.query_map(params![p, d, h, limit as i64], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// Every `(tree, test)` red row of this project under this definition key, in any tree.
    pub fn reds_for_key(
        &self,
        project: &str,
        def_hash: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let (p, d) = (project.to_string(), def_hash.to_string());
        self.read(move |c| {
            let mut q =
                c.prepare("SELECT tree, test FROM test_reds WHERE project = ?1 AND def_hash = ?2")?;
            let rows = q.query_map(params![p, d], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
    }

    /// The trees (with when) this project saw `test` red on, under any suite definition. A
    /// recorded name that is `test` plus a run note (`s14 (over 900 s)`) is the same test.
    pub fn red_trees_of(
        &self,
        project: &str,
        test: &str,
    ) -> Result<Vec<(String, u64)>, StoreError> {
        let (p, t) = (project.to_string(), test.to_string());
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT tree, MAX(at_ms) FROM test_reds WHERE project = ?1 \
                 AND (test = ?2 OR substr(test, 1, length(?2) + 2) = ?2 || ' (') GROUP BY tree",
            )?;
            let rows = q.query_map(params![p, t], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })?;
            rows.collect()
        })
    }

    /// `(tree, test)` of every green row of `project` for one of `tests` on one of `trees`,
    /// under any suite definition or host but `develop`, that no red row of the same tree and
    /// test is as new as (task 3818). The keys of the trees are found first, so the greens read are names times
    /// those few keys, each by primary key: never the greens of every tree the project tested.
    pub fn green_rows_of(
        &self,
        project: &str,
        tests: &[String],
        trees: &[String],
    ) -> Result<Vec<(String, String)>, StoreError> {
        if tests.is_empty() || trees.is_empty() {
            return Ok(vec![]);
        }
        self.shared.green_rows_reads.fetch_add(1, Ordering::SeqCst);
        let p = project.to_string();
        let (tests, trees) = (distinct(tests), distinct(trees));
        self.read(move |c| {
            let mut out = vec![];
            for some_trees in trees.chunks(IN_LIST_MAX) {
                for some_tests in tests.chunks(IN_LIST_MAX) {
                    let t_marks = vec!["?"; some_trees.len()].join(",");
                    let n_marks = vec!["?"; some_tests.len()].join(",");
                    let mut q = c.prepare(&format!(
                        "WITH reds AS MATERIALIZED (SELECT tree, test, at_ms FROM test_reds \
                           WHERE project = ? AND tree IN ({t_marks})) \
                         SELECT DISTINCT k.tree, n.name FROM test_green_keys k \
                         CROSS JOIN test_green_names n \
                         CROSS JOIN test_greens g ON g.key_id = k.id AND g.name_id = n.id \
                         WHERE k.project = ? AND k.host_kind NOT IN ('develop', 'local-step') \
                         AND k.tree IN ({t_marks}) \
                         AND n.name IN ({n_marks}) \
                         AND NOT EXISTS (SELECT 1 FROM reds r WHERE r.tree = k.tree \
                           AND (r.test = n.name \
                             OR substr(r.test, 1, length(n.name) + 2) = n.name || ' (') \
                           AND r.at_ms >= g.at_ms)"
                    ))?;
                    let args = std::iter::once(&p)
                        .chain(some_trees)
                        .chain(std::iter::once(&p))
                        .chain(some_trees)
                        .chain(some_tests);
                    let rows = q.query_map(rusqlite::params_from_iter(args), |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
                    for row in rows {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
    }

    /// How many times [`Store::green_rows_of`] read the greens (for tests).
    pub fn green_rows_reads(&self) -> u64 {
        self.shared.green_rows_reads.load(Ordering::SeqCst)
    }

    /// A cheap marker of the green and red rows of `trees`: while it is the same,
    /// [`Store::green_rows_of`] answers the same for the same names and trees. It is the number
    /// and the sum of the newest times of the green keys (`develop` and `local-step` ones left
    /// out, which are no green rows), then of the red rows. A green added
    /// to a key always moves its `last_ms` on, and a red added or recorded again moves the
    /// second pair.
    pub fn green_marker(&self, project: &str, trees: &[String]) -> Result<[i64; 4], StoreError> {
        let p = project.to_string();
        let trees = distinct(trees);
        self.read(move |c| {
            let mut out = [0i64; 4];
            for some in trees.chunks(IN_LIST_MAX) {
                let marks = vec!["?"; some.len()].join(",");
                for (at, from) in [
                    (
                        0,
                        "COALESCE(SUM(last_ms), 0) FROM test_green_keys \
                         WHERE host_kind NOT IN ('develop', 'local-step') AND",
                    ),
                    (2, "COALESCE(SUM(at_ms), 0) FROM test_reds WHERE"),
                ] {
                    let sql = format!("SELECT COUNT(*), {from} project = ? AND tree IN ({marks})");
                    let args = std::iter::once(&p).chain(some);
                    let (n, sum): (i64, i64) =
                        c.query_row(&sql, rusqlite::params_from_iter(args), |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?;
                    out[at] += n;
                    out[at + 1] += sum;
                }
            }
            Ok(out)
        })
    }

    /// The names seen red on this tree under this suite definition.
    pub fn red_names(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
    ) -> Result<std::collections::BTreeSet<String>, StoreError> {
        let (p, d, t) = (project.to_string(), def_hash.to_string(), tree.to_string());
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT test FROM test_reds WHERE project = ?1 AND def_hash = ?2 AND tree = ?3",
            )?;
            let rows = q.query_map(params![p, d, t], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// A run of this key finished every shard and executed `executed` tests: the complete
    /// listing that lets a caller know nothing is left to run (#2871).
    #[allow(clippy::too_many_arguments)]
    pub fn put_test_green_run(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
        executed: usize,
        run: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, d, t, h, r) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            host_kind.to_string(),
            run.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO test_green_runs(project, def_hash, tree, host_kind, executed, run, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7) \
                 ON CONFLICT(project, def_hash, tree, host_kind) DO UPDATE SET \
                   executed = MAX(executed, excluded.executed), run = excluded.run, at_ms = excluded.at_ms",
                params![p, d, t, h, executed as i64, r, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// `(executed, run)` of the complete listing recorded for this key, if any.
    pub fn test_green_run(
        &self,
        project: &str,
        def_hash: &str,
        tree: &str,
        host_kind: &str,
    ) -> Result<Option<(usize, String)>, StoreError> {
        let (p, d, t, h) = (
            project.to_string(),
            def_hash.to_string(),
            tree.to_string(),
            host_kind.to_string(),
        );
        self.read(move |c| {
            c.query_row(
                "SELECT executed, run FROM test_green_runs \
                 WHERE project = ?1 AND def_hash = ?2 AND tree = ?3 AND host_kind = ?4",
                params![p, d, t, h],
                |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, String>(1)?)),
            )
            .optional()
        })
    }

    /// A green run of a test executable built from the input key `key` (s707). A key already
    /// recorded red stays red: a red then a green on the same inputs is a flaky test, not a
    /// proof.
    #[allow(clippy::too_many_arguments)]
    pub fn put_target_green(
        &self,
        project: &str,
        suite: &str,
        target: &str,
        key: &str,
        tests: usize,
        tree: &str,
        task: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, t, k, tr) = (
            project.to_string(),
            suite.to_string(),
            target.to_string(),
            key.to_string(),
            tree.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO target_runs(project, suite, target, key, state, tests, tree, task, at_ms) \
                 VALUES (?1,?2,?3,?4,'green',?5,?6,?7,?8) \
                 ON CONFLICT(project, suite, target, key) DO NOTHING",
                params![p, s, t, k, tests as i64, tr, task as i64, now_ms as i64],
            )?;
            // Only the newest keys of a target are kept.
            c.execute(
                "DELETE FROM target_runs WHERE project = ?1 AND suite = ?2 AND target = ?3 AND rowid NOT IN \
                 (SELECT rowid FROM target_runs WHERE project = ?1 AND suite = ?2 AND target = ?3 \
                  ORDER BY at_ms DESC, rowid DESC LIMIT 40)",
                params![p, s, t],
            )
            .map(|_| ())
        })
    }

    /// A red run of a test executable built from `key`: never reused, and a later green on the
    /// same key does not make it reusable (s707).
    #[allow(clippy::too_many_arguments)]
    pub fn put_target_red(
        &self,
        project: &str,
        suite: &str,
        target: &str,
        key: &str,
        tree: &str,
        task: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, t, k, tr) = (
            project.to_string(),
            suite.to_string(),
            target.to_string(),
            key.to_string(),
            tree.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO target_runs(project, suite, target, key, state, tests, tree, task, at_ms) \
                 VALUES (?1,?2,?3,?4,'red',0,?5,?6,?7)",
                params![p, s, t, k, tr, task as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// `(tests, tree, task)` of the green run of this target on exactly these inputs, if one
    /// is recorded and no red or flaky run of them is (s707).
    pub fn target_green(
        &self,
        project: &str,
        suite: &str,
        target: &str,
        key: &str,
    ) -> Result<Option<(usize, String, u64)>, StoreError> {
        let (p, s, t, k) = (
            project.to_string(),
            suite.to_string(),
            target.to_string(),
            key.to_string(),
        );
        self.read(move |c| {
            c.query_row(
                "SELECT tests, tree, task FROM target_runs \
                 WHERE project = ?1 AND suite = ?2 AND target = ?3 AND key = ?4 AND state = 'green'",
                params![p, s, t, k],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as usize,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()
        })
    }

    /// Forget every recorded key of a suite: a full run that was red where a reuse said green
    /// shows the key computation cannot be trusted (s707).
    pub fn clear_target_runs(&self, project: &str, suite: &str) -> Result<usize, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM target_runs WHERE project = ?1 AND suite = ?2",
                params![p, s],
            )
        })
    }

    /// The median run time of each recorded test executable of a suite (s649).
    pub fn target_medians(
        &self,
        project: &str,
        suite: &str,
    ) -> Result<std::collections::BTreeMap<String, u64>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT target, ms FROM target_times WHERE project = ?1 AND suite = ?2 \
                 ORDER BY target, at_ms DESC",
            )?;
            let rows = st.query_map(params![p, s], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
            })?;
            let mut by: std::collections::BTreeMap<String, Vec<u64>> = Default::default();
            for (t, ms) in rows.filter_map(Result::ok) {
                by.entry(t).or_default().push(ms);
            }
            Ok(by.into_iter().map(|(t, v)| (t, test_median(&v))).collect())
        })
    }

    /// The median run time of each recorded test of a suite (#701): the weights a suite split
    /// across runners is balanced by. `host` `None` takes every row; `Some(h)` takes the rows of
    /// host `h` and, for a test with none, the rows recorded before hosts were kept (`''`).
    pub fn test_medians(
        &self,
        project: &str,
        suite: &str,
        host: Option<&str>,
    ) -> Result<std::collections::BTreeMap<String, u64>, StoreError> {
        let (p, s, h) = (
            project.to_string(),
            suite.to_string(),
            host.map(str::to_string),
        );
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT test, host, ms FROM test_times WHERE project = ?1 AND suite = ?2 \
                 ORDER BY test, at_ms DESC",
            )?;
            let rows = st.query_map(params![p, s], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            // Per test: the times of the wanted host, and the times of unknown host.
            type Pair = (Vec<u64>, Vec<u64>);
            let mut by: std::collections::BTreeMap<String, Pair> = Default::default();
            for (t, host, ms) in rows.filter_map(Result::ok) {
                let e = by.entry(t).or_default();
                match &h {
                    None => e.0.push(ms),
                    Some(w) if *w == host => e.0.push(ms),
                    Some(_) if host.is_empty() => e.1.push(ms),
                    Some(_) => {}
                }
            }
            Ok(by
                .into_iter()
                .filter_map(|(t, (own, unknown))| {
                    let v = if own.is_empty() { unknown } else { own };
                    (!v.is_empty()).then(|| (t, test_median(&v)))
                })
                .collect())
        })
    }

    /// The names of the tests of `suite` that have been seen to pass in a green run (#701).
    pub fn passing_names(&self, suite: &str) -> Result<Vec<String>, StoreError> {
        let s = suite.to_string();
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT test FROM seen_passing WHERE suite = ?1 ORDER BY test")?;
            let rows = st.query_map(params![s], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// The tests with the longest median time over their recorded runs (s634), longest first,
    /// at most `limit`. `project` narrows to one project. Each is
    /// `(project, suite, test, median_ms, runs, suite_total_ms)`, the last being the sum of the
    /// medians of every test of that suite (what the share is taken of).
    pub fn slowest_tests(
        &self,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SlowTest>, StoreError> {
        let p = project.map(str::to_string);
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, suite, test, host, ms FROM test_times \
                 WHERE ?1 IS NULL OR project = ?1 \
                 ORDER BY project, suite, test, host, at_ms DESC",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?.max(0) as u64,
                ))
            })?;
            let mut by: std::collections::BTreeMap<SlowKey, Vec<u64>> = Default::default();
            for row in rows.filter_map(Result::ok) {
                by.entry((row.0, row.1, row.2, row.3))
                    .or_default()
                    .push(row.4);
            }
            Ok(rank_slowest(by, limit))
        })
    }

    /// What a build or run of a suite is expected to take at most (s385): the longest of its
    /// last five, plus a quarter. `None` with fewer than two on record.
    pub fn suite_estimate(
        &self,
        project: &str,
        suite: &str,
        phase: &str,
    ) -> Result<Option<u64>, StoreError> {
        let (p, s, ph) = (project.to_string(), suite.to_string(), phase.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT ms FROM suite_times WHERE project = ?1 AND suite = ?2 AND phase = ?3 \
                 ORDER BY at_ms DESC LIMIT 5",
            )?;
            let ms: Vec<u64> = st
                .query_map(params![p, s, ph], |r| r.get::<_, i64>(0))?
                .filter_map(Result::ok)
                .map(|v| v.max(0) as u64)
                .collect();
            Ok((ms.len() >= 2).then(|| {
                let longest = ms.iter().copied().max().unwrap_or(0);
                longest.saturating_add(longest / 4)
            }))
        })
    }

    pub fn evidence(
        &self,
        tree: &str,
        suite: &str,
    ) -> Result<Option<(usize, usize, u64)>, StoreError> {
        let (t, s) = (tree.to_string(), suite.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT executed, passed, task FROM evidence WHERE tree = ?1 AND suite = ?2",
                params![t, s],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as usize,
                        r.get::<_, i64>(1)? as usize,
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()
        })
    }

    /// Remember how a test command ended on this exact content tree: green, or red with
    /// the tests that failed. A later result for the same tree and command replaces it.
    pub fn put_command_run(
        &self,
        tree: &str,
        cmd: &str,
        green: bool,
        source: &str,
        names: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (t, k, s, n) = (
            tree.to_string(),
            cmd.to_string(),
            source.to_string(),
            names.join("\n"),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO command_runs(tree, cmd, green, source, names, at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![t, k, green as i64, s, n, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Record one full `run_check` of a develop step (s511): `tests` are the failing tests as
    /// `suite<TAB>test` entries.
    pub fn put_check_run(
        &self,
        task: u64,
        run: u64,
        at_ms: u64,
        green: bool,
        tests: &[String],
    ) -> Result<(), StoreError> {
        let t = tests.join("\n");
        self.write(move |c| {
            c.execute(
                "INSERT INTO check_runs(task, run, at_ms, green, tests) VALUES (?1,?2,?3,?4,?5)",
                params![task as i64, run as i64, at_ms as i64, green as i64, t],
            )
            .map(|_| ())
        })
    }

    /// The recorded full runs of the step run that recorded last for `task`, oldest first:
    /// `(at_ms, green, failing tests)`.
    pub fn check_runs(&self, task: u64) -> Result<Vec<(u64, bool, Vec<String>)>, StoreError> {
        self.read(move |c| {
            let last: Option<i64> = c
                .query_row(
                    "SELECT run FROM check_runs WHERE task = ?1 ORDER BY id DESC LIMIT 1",
                    params![task as i64],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(last) = last else { return Ok(vec![]) };
            let mut st = c.prepare(
                "SELECT at_ms, green, tests FROM check_runs WHERE task = ?1 AND run = ?2 ORDER BY id",
            )?;
            let rows = st.query_map(params![task as i64, last], |r| {
                let t: String = r.get(2)?;
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? != 0,
                    t.lines().map(str::to_string).collect(),
                ))
            })?;
            rows.collect()
        })
    }

    /// `(green, source, failing tests)` of the last recorded run of this command on this tree.
    pub fn command_run(
        &self,
        tree: &str,
        cmd: &str,
    ) -> Result<Option<(bool, String, Vec<String>)>, StoreError> {
        let (t, k) = (tree.to_string(), cmd.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT green, source, names FROM command_runs WHERE tree = ?1 AND cmd = ?2",
                params![t, k],
                |r| {
                    let names: String = r.get(2)?;
                    Ok((
                        r.get::<_, i64>(0)? != 0,
                        r.get::<_, String>(1)?,
                        names.lines().map(str::to_string).collect(),
                    ))
                },
            )
            .optional()
        })
    }

    /// Keep what a run on the develop commit `sha` did (#3750): `passes` are `(test, ms)` (0: not
    /// timed), `reds` the failed tests.
    #[allow(clippy::too_many_arguments)]
    pub fn record_test_history(
        &self,
        project: &str,
        group: &str,
        system: &str,
        sha: &str,
        passes: &[(String, u64)],
        reds: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, g, s, c_) = (
            project.to_string(),
            group.to_string(),
            system.to_string(),
            sha.to_string(),
        );
        let (passes, reds) = (passes.to_vec(), reds.to_vec());
        self.write(move |c| {
            let mut pass = c.prepare(
                "INSERT INTO test_history(project, grp, test, system, pass_sha, pass_ms, took_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(project, grp, test, system) DO UPDATE \
                 SET pass_sha = excluded.pass_sha, pass_ms = excluded.pass_ms, \
                 took_ms = CASE WHEN excluded.took_ms > 0 THEN excluded.took_ms ELSE took_ms END",
            )?;
            for (name, ms) in &passes {
                pass.execute(params![p, g, name, s, c_, now_ms as i64, *ms as i64])?;
            }
            let mut red = c.prepare(
                "INSERT INTO test_history(project, grp, test, system, red_sha, red_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(project, grp, test, system) DO UPDATE \
                 SET red_sha = excluded.red_sha, red_ms = excluded.red_ms",
            )?;
            for name in &reds {
                // A millisecond later than a pass of the same moment, so the red wins.
                red.execute(params![p, g, name, s, c_, now_ms as i64 + 1])?;
            }
            Ok(())
        })
    }

    /// A slice asked for these tests (`(group, test, system)`).
    pub fn note_tests_tried(
        &self,
        project: &str,
        tests: &[(String, String, String)],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, t) = (project.to_string(), tests.to_vec());
        self.write(move |c| {
            let mut ins = c.prepare(
                "INSERT INTO test_history(project, grp, test, system, tried_ms) \
                 VALUES (?1,?2,?3,?4,?5) ON CONFLICT(project, grp, test, system) DO UPDATE \
                 SET tried_ms = excluded.tried_ms",
            )?;
            for (group, test, system) in &t {
                ins.execute(params![p, group, test, system, now_ms as i64])?;
            }
            Ok(())
        })
    }

    /// Everything [`Store::record_test_history`] keeps of a project.
    pub fn test_history(
        &self,
        project: &str,
    ) -> Result<
        std::collections::BTreeMap<mason_core::rolling::Id, mason_core::rolling::Record>,
        StoreError,
    > {
        let p = project.to_string();
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT grp, test, system, pass_sha, pass_ms, red_sha, red_ms, tried_ms, took_ms \
                 FROM test_history WHERE project = ?1",
            )?;
            let rows = q.query_map(params![p], |r| {
                Ok((
                    mason_core::rolling::Id {
                        group: r.get(0)?,
                        name: r.get(1)?,
                        system: r.get(2)?,
                    },
                    mason_core::rolling::Record {
                        pass_sha: r.get(3)?,
                        pass_ms: r.get::<_, i64>(4)? as u64,
                        red_sha: r.get(5)?,
                        red_ms: r.get::<_, i64>(6)? as u64,
                        tried_ms: r.get::<_, i64>(7)? as u64,
                        took_ms: r.get::<_, i64>(8)? as u64,
                    },
                ))
            })?;
            rows.collect()
        })
    }

    /// The tests of `suite` that have had a time recorded since `since_ms`.
    pub fn tests_timed_since(
        &self,
        project: &str,
        suite: &str,
        since_ms: u64,
    ) -> Result<Vec<String>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT DISTINCT test FROM test_times WHERE project = ?1 AND suite = ?2 AND at_ms >= ?3",
            )?;
            let rows = q.query_map(params![p, s, since_ms as i64], |r| r.get(0))?;
            rows.collect()
        })
    }

    /// Every test has a standing pass on `sha` (#3750).
    pub fn put_rolling_tested(
        &self,
        project: &str,
        sha: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s) = (project.to_string(), sha.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO rolling_tested(project, sha, at_ms) VALUES (?1,?2,?3)",
                params![p, s, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    pub fn rolling_tested(&self, project: &str, sha: &str) -> Result<bool, StoreError> {
        let (p, s) = (project.to_string(), sha.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT 1 FROM rolling_tested WHERE project = ?1 AND sha = ?2",
                params![p, s],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
        })
    }

    /// Keep the verdict row of a base commit (#4318). `checking`: a check of it is going.
    pub fn put_base_verdict(&self, row: &BaseVerdictRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO base_verdict(project, sha, state, body, checking, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    r.project,
                    r.sha,
                    r.state,
                    r.body,
                    r.checking,
                    r.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    /// The verdict rows of `project`, newest first (at most 200).
    pub fn base_verdicts(&self, project: &str) -> Result<Vec<BaseVerdictRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT project, sha, state, body, checking, at_ms FROM base_verdict \
                 WHERE project = ?1 ORDER BY at_ms DESC, rowid DESC LIMIT 200",
            )?;
            let rows = q.query_map(params![p], |r| {
                Ok(BaseVerdictRow {
                    project: r.get(0)?,
                    sha: r.get(1)?,
                    state: r.get(2)?,
                    body: r.get(3)?,
                    checking: r.get::<_, i64>(4)? != 0,
                    at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// A suite went green for this base: its test count is the next run's expected total.
    pub fn put_suite_green(
        &self,
        project: &str,
        suite: &str,
        base: &str,
        executed: usize,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO suite_green(project, suite, base, executed, at_ms) VALUES (?1,?2,?3,?4,?5)",
                params![p, s, b, executed as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The test count of the last green run of this suite: on this base if it has one, else
    /// the most recent on any base (the base moves with every landing, a suite's size hardly does).
    pub fn suite_green(
        &self,
        project: &str,
        suite: &str,
        base: &str,
    ) -> Result<Option<usize>, StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT executed FROM suite_green WHERE project = ?1 AND suite = ?2
                 ORDER BY (base = ?3) DESC, at_ms DESC LIMIT 1",
                params![p, s, b],
                |r| Ok(r.get::<_, i64>(0)? as usize),
            )
            .optional()
        })
    }

    /// A run at the base itself (no task) saw this many tests of the suite: the expected
    /// total shown for later test steps. Not read by any gate.
    pub fn put_suite_size(
        &self,
        project: &str,
        suite: &str,
        base: &str,
        executed: usize,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO suite_size(project, suite, base, executed, at_ms) VALUES (?1,?2,?3,?4,?5)",
                params![p, s, b, executed as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The suite's size from a base-level run: on this base if it has one, else the most
    /// recent on any base.
    pub fn suite_size(
        &self,
        project: &str,
        suite: &str,
        base: &str,
    ) -> Result<Option<usize>, StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT executed FROM suite_size WHERE project = ?1 AND suite = ?2
                 ORDER BY (base = ?3) DESC, at_ms DESC LIMIT 1",
                params![p, s, b],
                |r| Ok(r.get::<_, i64>(0)? as usize),
            )
            .optional()
        })
    }

    /// A suite went green at this base with these known-red tests skipped. Not the whole
    /// suite's green: `suite_green` is left alone.
    pub fn put_suite_skip_green(
        &self,
        project: &str,
        suite: &str,
        base: &str,
        executed: usize,
        skipped: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        let skipped = skipped.join("\n");
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO suite_skip_green(project, suite, base, executed, skipped, at_ms) VALUES (?1,?2,?3,?4,?5,?6)",
                params![p, s, b, executed as i64, skipped, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Every base a suite was green at with tests skipped, newest first, with those tests.
    pub fn suite_skip_green_bases(
        &self,
        project: &str,
        suite: &str,
    ) -> Result<Vec<(String, Vec<String>)>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT base, skipped FROM suite_skip_green WHERE project = ?1 AND suite = ?2
                 ORDER BY at_ms DESC",
            )?;
            let rows = st.query_map(params![p, s], |r| {
                let skipped: String = r.get(1)?;
                Ok((
                    r.get::<_, String>(0)?,
                    skipped.lines().map(str::to_string).collect(),
                ))
            })?;
            rows.collect()
        })
    }

    /// What fails at a base commit, cached so it is only worked out once.
    pub fn put_baseline(
        &self,
        base: &str,
        suite: &str,
        failing: &[String],
        names: &[String],
        executed: usize,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (b, s, f, n) = (
            base.to_string(),
            suite.to_string(),
            failing.join("\n"),
            names.join("\n"),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO baselines(base, suite, failing, names, executed, at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![b, s, f, n, executed as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// [`Store::put_baseline`] with the hash of the suite's definition (s478).
    #[allow(clippy::too_many_arguments)]
    pub fn put_baseline_hashed(
        &self,
        base: &str,
        suite: &str,
        failing: &[String],
        names: &[String],
        executed: usize,
        now_ms: u64,
        def_hash: &str,
    ) -> Result<(), StoreError> {
        let (b, s, f, n, h) = (
            base.to_string(),
            suite.to_string(),
            failing.join("\n"),
            names.join("\n"),
            def_hash.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO baselines(base, suite, failing, names, executed, at, def_hash) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![b, s, f, n, executed as i64, now_ms as i64, h],
            )
            .map(|_| ())
        })
    }

    /// The newest baselines of a suite taken with this definition hash, newest first:
    /// `(base, failing, names, executed)` (s478).
    #[allow(clippy::type_complexity)]
    pub fn ancestor_baselines(
        &self,
        suite: &str,
        def_hash: &str,
        limit: usize,
    ) -> Result<Vec<(String, Vec<String>, Vec<String>, usize)>, StoreError> {
        let (s, h) = (suite.to_string(), def_hash.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT base, failing, names, executed FROM baselines
                 WHERE suite = ?1 AND def_hash = ?2 AND def_hash != '' AND partial = 0 ORDER BY at DESC LIMIT ?3",
            )?;
            let rows = st.query_map(params![s, h, limit as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? as usize,
                ))
            })?;
            rows.map(|r| {
                r.map(|(b, f, n, e)| {
                    (
                        b,
                        f.lines().map(String::from).collect(),
                        n.lines().map(String::from).collect(),
                        e,
                    )
                })
            })
            .collect()
        })
    }

    /// The failing tests of every baseline run (a develop run of a suite) recorded at or after
    /// `from_ms`: `(at_ms, suite, tests)`, oldest first. The narrowing replay (#2353) reads
    /// them as the reds that came after a task landed.
    pub fn baseline_reds_since(
        &self,
        from_ms: u64,
    ) -> Result<Vec<(u64, String, Vec<String>)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT at, suite, failing FROM baselines WHERE at >= ?1 AND failing != '' \
                 ORDER BY at",
            )?;
            let rows = st.query_map(params![from_ms as i64], |r| {
                let f: String = r.get(2)?;
                Ok((
                    r.get::<_, i64>(0)?.max(0) as u64,
                    r.get::<_, String>(1)?,
                    f.lines()
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect(),
                ))
            })?;
            rows.collect()
        })
    }

    /// What is red on develop for `suite`: `(base, failing tests)`. The newest whole-suite
    /// baseline says which tests failed on the tree develop had (s520). A partial baseline
    /// (#1023) taken later, at a newer tip, says more about the tests it ran: one that passes a
    /// test takes it off the list, and one that still fails it moves the base to that tip.
    pub fn latest_baseline(
        &self,
        suite: &str,
    ) -> Result<Option<(String, Vec<String>)>, StoreError> {
        let s = suite.to_string();
        self.read(move |c| {
            let whole: Option<(String, String, i64)> = c
                .query_row(
                    "SELECT base, failing, at FROM baselines
                     WHERE suite = ?1 AND partial = 0 ORDER BY at DESC LIMIT 1",
                    params![s],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            // With no whole-suite row, partial rows alone still say what they found red (a test
            // seen failing at the tip by the red-develop watch); they are never a whole suite.
            let (base, failing, at) = whole.unwrap_or_else(|| (String::new(), String::new(), -1));
            let mut red: Vec<String> = failing.lines().map(str::to_string).collect();
            let mut shown = base;
            let mut st = c.prepare(
                "SELECT base, failing, names FROM baselines
                 WHERE suite = ?1 AND partial = 1 AND at > ?2 ORDER BY at ASC",
            )?;
            let rows = st.query_map(params![s, at], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (pbase, pfailing, ptested) = row?;
                let tested: Vec<&str> = ptested.lines().collect();
                let failed: Vec<&str> = pfailing.lines().collect();
                let before = red.clone();
                // A newer partial row overrides an older one: they come in time order.
                red.retain(|t| !tested.contains(&t.as_str()) || failed.contains(&t.as_str()));
                for f in &failed {
                    if !red.iter().any(|t| t == f) {
                        red.push((*f).to_string());
                    }
                }
                if red != before || !failed.is_empty() {
                    shown = pbase;
                }
            }
            Ok((!shown.is_empty()).then_some((shown, red)))
        })
    }

    /// Note that the red-develop watch probed `tests` of `suite` of `project` at `tip`.
    pub fn put_red_probe(
        &self,
        project: &str,
        suite: &str,
        tip: &str,
        tests: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, t, k) = (
            project.to_string(),
            suite.to_string(),
            tip.to_string(),
            probe_key(tests),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO red_probes(project, suite, tip, tests, at_ms)
                 VALUES (?1,?2,?3,?4,?5)",
                params![p, s, t, k, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Was this set of tests probed at `tip` already?
    pub fn red_probed(
        &self,
        project: &str,
        suite: &str,
        tip: &str,
        tests: &[String],
    ) -> Result<bool, StoreError> {
        let (p, s, t, k) = (
            project.to_string(),
            suite.to_string(),
            tip.to_string(),
            probe_key(tests),
        );
        self.read(move |c| {
            c.query_row(
                "SELECT 1 FROM red_probes WHERE project=?1 AND suite=?2 AND tip=?3 AND tests=?4",
                params![p, s, t, k],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
        })
    }

    /// `(failing, tested)` of the partial baseline at `base`, if one was taken.
    #[allow(clippy::type_complexity)]
    pub fn partial_baseline(
        &self,
        base: &str,
        suite: &str,
    ) -> Result<Option<(Vec<String>, Vec<String>)>, StoreError> {
        let (b, s) = (base.to_string(), suite.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT failing, names FROM baselines WHERE base = ?1 AND suite = ?2 AND partial = 1",
                params![b, s],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map(|o| {
                o.map(|(f, n)| {
                    (
                        f.lines().map(String::from).collect(),
                        n.lines().map(String::from).collect(),
                    )
                })
            })
        })
    }

    /// A partial baseline (#1023): `tested` are the tests run at `base` (a rerun narrowed to a
    /// stale baseline's reds) and `failing` those that failed. An existing whole-suite row of the
    /// same base is kept: it already says more.
    pub fn put_partial_baseline(
        &self,
        base: &str,
        suite: &str,
        failing: &[String],
        tested: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (b, s, f, n) = (
            base.to_string(),
            suite.to_string(),
            failing.join("\n"),
            tested.join("\n"),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO baselines(base, suite, failing, names, executed, at, partial)
                 VALUES (?1,?2,?3,?4,0,?5,1)
                 ON CONFLICT(base, suite) DO UPDATE SET failing = excluded.failing,
                     names = excluded.names, at = excluded.at WHERE baselines.partial = 1",
                params![b, s, f, n, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The tests a task's last check of `suite` failed (replacing what was there for the suite).
    pub fn put_red_sightings(
        &self,
        task: u64,
        suite: &str,
        tests: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), tests.to_vec());
        self.write(move |c| {
            c.execute(
                "DELETE FROM red_sightings WHERE task = ?1 AND suite = ?2",
                params![task as i64, s],
            )?;
            for test in &t {
                c.execute(
                    "INSERT OR REPLACE INTO red_sightings(task, suite, test, at_ms) VALUES (?1,?2,?3,?4)",
                    params![task as i64, s, test, now_ms as i64],
                )?;
            }
            Ok(())
        })
    }

    /// `(task, suite, test, at_ms)` of every sighting since `since_ms`.
    pub fn red_sightings_since(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(u64, String, String, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT task, suite, test, at_ms FROM red_sightings WHERE at_ms >= ?1 ORDER BY task, suite, test",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// Forget a task's sightings of these tests of `suite`, or all of the task's (`None`).
    pub fn clear_red_sightings(
        &self,
        task: u64,
        suite: &str,
        tests: Option<&[String]>,
    ) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), tests.map(<[String]>::to_vec));
        self.write(move |c| {
            match &t {
                None => c.execute(
                    "DELETE FROM red_sightings WHERE task = ?1 AND suite = ?2",
                    params![task as i64, s],
                )?,
                Some(ts) => {
                    for test in ts {
                        c.execute(
                            "DELETE FROM red_sightings WHERE task = ?1 AND suite = ?2 AND test = ?3",
                            params![task as i64, s, test],
                        )?;
                    }
                    0
                }
            };
            Ok(())
        })
    }

    /// Something to tell the agent of `task` at its next tool result.
    pub fn push_red_note(&self, task: u64, text: &str, now_ms: u64) -> Result<(), StoreError> {
        let t = text.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT INTO red_notes(task, text, at_ms) VALUES (?1,?2,?3)",
                params![task as i64, t, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The notes waiting for `task`, oldest first; they are removed as they are read.
    pub fn take_red_notes(&self, task: u64) -> Result<Vec<String>, StoreError> {
        self.write(move |c| {
            let mut st = c.prepare("SELECT text FROM red_notes WHERE task = ?1 ORDER BY id")?;
            let out: Vec<String> = st
                .query_map(params![task as i64], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            drop(st);
            c.execute(
                "DELETE FROM red_notes WHERE task = ?1",
                params![task as i64],
            )?;
            Ok(out)
        })
    }

    /// Develop was merged into the task's worktree from outside the session: count it, so a
    /// check that waited on the old tree builds again on the new one.
    pub fn bump_red_folds(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT INTO red_folds(task, n) VALUES (?1, 1)
                 ON CONFLICT(task) DO UPDATE SET n = n + 1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    pub fn red_folds(&self, task: u64) -> Result<u64, StoreError> {
        self.read(move |c| {
            Ok(c.query_row(
                "SELECT n FROM red_folds WHERE task = ?1",
                params![task as i64],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0) as u64)
        })
    }

    /// A fix develop has that this task's branch could not take: `(tests, base, why, since_ms)`.
    pub fn put_red_fix_pending(
        &self,
        task: u64,
        tests: &[String],
        base: &str,
        why: &str,
        since_ms: u64,
    ) -> Result<(), StoreError> {
        let (t, b, w) = (tests.join("\n"), base.to_string(), why.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO red_fix_pending(task, tests, base, why, since_ms) VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(task) DO UPDATE SET tests = excluded.tests, base = excluded.base,
                     why = excluded.why",
                params![task as i64, t, b, w, since_ms as i64],
            )
            .map(|_| ())
        })
    }

    pub fn clear_red_fix_pending(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM red_fix_pending WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// `(task, tests, base, why, since_ms)` of every fix still waiting.
    #[allow(clippy::type_complexity)]
    pub fn red_fix_pending(
        &self,
    ) -> Result<Vec<(u64, Vec<String>, String, String, u64)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, tests, base, why, since_ms FROM red_fix_pending ORDER BY task",
            )?;
            let rows = st.query_map([], |r| {
                let t: String = r.get(1)?;
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    t.lines().map(str::to_string).collect(),
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// `(failing, all test names)` at a base commit, if it was worked out.
    #[allow(clippy::type_complexity)]
    pub fn baseline(
        &self,
        base: &str,
        suite: &str,
    ) -> Result<Option<(Vec<String>, Vec<String>)>, StoreError> {
        let (b, s) = (base.to_string(), suite.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT failing, names FROM baselines WHERE base = ?1 AND suite = ?2 AND partial = 0",
                params![b, s],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map(|o| {
                o.map(|(f, n)| {
                    (
                        f.lines().map(String::from).collect(),
                        n.lines().map(String::from).collect(),
                    )
                })
            })
        })
    }

    /// Every base commit where some suite's recorded baseline ran `test` and it passed: the
    /// run executed something, built, was not vacuous, and the name is in `names` and not in
    /// `failing`. Any suite, any project (baselines carry no project). Oldest first.
    pub fn baseline_green_bases(&self, test: &str) -> Result<Vec<String>, StoreError> {
        let t = test.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT base, failing, names FROM baselines
                 WHERE executed > 0 AND build_error = '' AND vacuous = 0 AND instr(names, ?1) > 0
                 ORDER BY at",
            )?;
            let rows = st.query_map(params![t], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut out: Vec<String> = vec![];
            for row in rows {
                let (base, failing, names) = row?;
                if names.lines().any(|n| n == t)
                    && !failing.lines().any(|n| n == t)
                    && !out.contains(&base)
                {
                    out.push(base);
                }
            }
            Ok(out)
        })
    }

    /// The bases of the recorded baselines in which `test` failed, in any suite.
    pub fn baseline_red_bases(&self, test: &str) -> Result<Vec<String>, StoreError> {
        let t = test.to_string();
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT base, failing FROM baselines WHERE instr(failing, ?1) > 0")?;
            let rows = st.query_map(params![t], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut out: Vec<String> = vec![];
            for row in rows {
                let (base, failing) = row?;
                if failing.lines().any(|n| n == t) {
                    out.push(base);
                }
            }
            Ok(out)
        })
    }

    /// Every baseline recorded for `suite`, newest first: `(base, at_ms, profile, complete)`.
    /// A row that is not `complete` was written by an ordinary whole-suite run and only has
    /// `failing`, `names` and `executed`; its other fields are defaults and mean nothing.
    pub fn baseline_profiles(
        &self,
        suite: &str,
    ) -> Result<Vec<(String, u64, BaseProfile, bool)>, StoreError> {
        let s = suite.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT base, at, failing, names, executed, build_error, vacuous, red, first_error, complete
                 FROM baselines WHERE suite = ?1 ORDER BY at DESC",
            )?;
            let rows = st.query_map(params![s], |r| {
                let build: String = r.get(5)?;
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    BaseProfile {
                        failing: r.get::<_, String>(2)?.lines().map(String::from).collect(),
                        names: r.get::<_, String>(3)?.lines().map(String::from).collect(),
                        executed: r.get::<_, i64>(4)? as usize,
                        build_error: (!build.is_empty()).then_some(build),
                        vacuous: r.get(6)?,
                        red: r.get(7)?,
                        first_error: r.get(8)?,
                    },
                    r.get::<_, i64>(9)? != 0,
                ))
            })?;
            rows.collect()
        })
    }

    /// What a suite did at a base commit, with the facts a base-red comparison needs. Written
    /// once per (base, suite) and read back by [`Store::baseline_profile`].
    pub fn put_baseline_profile(
        &self,
        base: &str,
        suite: &str,
        p: &BaseProfile,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (b, s, p) = (base.to_string(), suite.to_string(), p.clone());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO baselines(base, suite, failing, names, executed, at,
                     build_error, vacuous, red, first_error, complete)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1)",
                params![
                    b,
                    s,
                    p.failing.join("\n"),
                    p.names.join("\n"),
                    p.executed as i64,
                    now_ms as i64,
                    p.build_error.clone().unwrap_or_default(),
                    p.vacuous,
                    p.red,
                    p.first_error
                ],
            )
            .map(|_| ())
        })
    }

    /// Forget every base profile of `suite` that is not green, and give how many went. Green
    /// rows and the partial rows of ordinary runs stay.
    pub fn drop_red_baseline_profiles(&self, suite: &str) -> Result<usize, StoreError> {
        let s = suite.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM baselines WHERE suite = ?1 AND complete = 1
                 AND (red != 0 OR vacuous != 0 OR build_error != '')",
                params![s],
            )
        })
    }

    /// The profile of a suite at a base commit, if one was recorded with every field.
    pub fn baseline_profile(
        &self,
        base: &str,
        suite: &str,
    ) -> Result<Option<BaseProfile>, StoreError> {
        let (b, s) = (base.to_string(), suite.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT failing, names, executed, build_error, vacuous, red, first_error
                 FROM baselines WHERE base = ?1 AND suite = ?2 AND complete = 1",
                params![b, s],
                |r| {
                    let build: String = r.get(3)?;
                    Ok(BaseProfile {
                        failing: r.get::<_, String>(0)?.lines().map(String::from).collect(),
                        names: r.get::<_, String>(1)?.lines().map(String::from).collect(),
                        executed: r.get::<_, i64>(2)? as usize,
                        build_error: (!build.is_empty()).then_some(build),
                        vacuous: r.get(4)?,
                        red: r.get(5)?,
                        first_error: r.get(6)?,
                    })
                },
            )
            .optional()
        })
    }

    /// Keep the hold a red post-land run put on a project (#3012); one row per project.
    pub fn put_postland_hold(
        &self,
        project: &str,
        reason: &str,
        fix: Option<u64>,
    ) -> Result<(), StoreError> {
        self.put_postland_hold_red(project, reason, fix, &[], 0)
    }

    /// [`Store::put_postland_hold`] with what was red (#3977): `(suite, test)`, the test empty
    /// for a suite that did not build. `since` is when the hold began, in ms (#4344); 0: not
    /// known, for [`Store::stamp_postland_hold`] to set.
    pub fn put_postland_hold_red(
        &self,
        project: &str,
        reason: &str,
        fix: Option<u64>,
        red: &[(String, String)],
        since: u64,
    ) -> Result<(), StoreError> {
        let (p, r) = (project.to_string(), reason.to_string());
        let red: String = red.iter().map(|(s, t)| format!("{s}\t{t}\n")).collect();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO postland_holds(project, reason, fix, red, since) \
                 VALUES (?1,?2,?3,?4,?5)",
                params![p, r, fix.map(|f| f as i64), red, since as i64],
            )
            .map(|_| ())
        })
    }

    /// When the project's kept post-land hold began, giving one that does not say `now` (#4344).
    pub fn stamp_postland_hold(&self, project: &str, now: u64) -> Result<u64, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE postland_holds SET since = ?2 WHERE project = ?1 AND since = 0",
                params![p, now as i64],
            )?;
            c.query_row(
                "SELECT since FROM postland_holds WHERE project = ?1",
                params![p],
                |r| r.get::<_, i64>(0),
            )
            .map(|s| s as u64)
        })
    }

    /// What the project's kept post-land hold saw red; empty when it names nothing.
    pub fn postland_hold_red(&self, project: &str) -> Result<Vec<(String, String)>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let red: Option<String> = c
                .query_row(
                    "SELECT red FROM postland_holds WHERE project = ?1",
                    params![p],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(red
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .map(|(s, t)| (s.to_string(), t.to_string()))
                .collect())
        })
    }

    /// End a project's post-land hold.
    pub fn clear_postland_hold(&self, project: &str) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute("DELETE FROM postland_holds WHERE project = ?1", params![p])
                .map(|_| ())
        })
    }

    /// Every kept post-land hold: `(project, reason, fix task)`.
    pub fn postland_holds(&self) -> Result<Vec<(String, String, Option<u64>)>, StoreError> {
        self.read(|c| {
            let mut q =
                c.prepare("SELECT project, reason, fix FROM postland_holds ORDER BY project")?;
            let rows = q.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<i64>>(2)?.map(|f| f as u64),
                ))
            })?;
            rows.collect()
        })
    }

    /// Record how one post-land run ended (#3878).
    pub fn add_postland_run(&self, run: &PostlandRun) -> Result<(), StoreError> {
        let r = run.clone();
        self.write(move |c| {
            c.execute(
                "INSERT INTO postland_runs(project, batches, tip, kind, outcome, detail, at_ms,
                 complete) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    r.project,
                    r.batches,
                    r.tip,
                    r.kind,
                    r.outcome,
                    r.detail,
                    r.at_ms as i64,
                    r.complete
                ],
            )
            .map(|_| ())
        })
    }

    /// The post-land runs recorded in `[from, to)`, of one project or all, oldest first.
    pub fn postland_runs(
        &self,
        project: Option<&str>,
        from: u64,
        to: u64,
    ) -> Result<Vec<PostlandRun>, StoreError> {
        let p = project.map(String::from);
        let clamp = |t: u64| i64::try_from(t).unwrap_or(i64::MAX);
        let (from, to) = (clamp(from), clamp(to));
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT project, batches, tip, kind, outcome, detail, at_ms, complete
                 FROM postland_runs
                 WHERE (?1 IS NULL OR project = ?1) AND at_ms >= ?2 AND at_ms < ?3
                 ORDER BY rowid",
            )?;
            let rows = q.query_map(params![p, from, to], |r| {
                Ok(PostlandRun {
                    project: r.get(0)?,
                    batches: r.get(1)?,
                    tip: r.get(2)?,
                    kind: r.get(3)?,
                    outcome: r.get(4)?,
                    detail: r.get(5)?,
                    at_ms: r.get::<_, i64>(6)? as u64,
                    complete: r.get::<_, i64>(7)? != 0,
                })
            })?;
            rows.collect()
        })
    }

    /// The batches a complete post-land run of `project` checked (#4462), of its newest 200 runs
    /// that are complete.
    pub fn postland_proved_batches(
        &self,
        project: &str,
    ) -> Result<std::collections::BTreeSet<u64>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut q = c.prepare(
                "SELECT batches FROM postland_runs WHERE project = ?1 AND complete = 1
                 ORDER BY rowid DESC LIMIT 200",
            )?;
            let rows = q.query_map(params![p], |r| r.get::<_, String>(0))?;
            let mut out = std::collections::BTreeSet::new();
            for row in rows {
                out.extend(row?.split(',').filter_map(|b| b.parse::<u64>().ok()));
            }
            Ok(out)
        })
    }

    /// A landing waits for its post-land run (#3012).
    pub fn add_postland_pending(
        &self,
        project: &str,
        batch: u64,
        commit: &str,
    ) -> Result<(), StoreError> {
        let (p, c2) = (project.to_string(), commit.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO postland_pending(project, batch, commit_sha) VALUES (?1,?2,?3)",
                params![p, batch as i64, c2],
            )
            .map(|_| ())
        })
    }

    /// The post-land run of a landing has finished: it is not owed any more.
    pub fn done_postland_pending(&self, project: &str, batch: u64) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM postland_pending WHERE project = ?1 AND batch = ?2",
                params![p, batch as i64],
            )
            .map(|_| ())
        })
    }

    /// Count a post-land run of a landing that gave no result; the count so far (#3993).
    pub fn count_postland_try(&self, project: &str, batch: u64) -> Result<u64, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.query_row(
                "UPDATE postland_pending SET tries = tries + 1
                 WHERE project = ?1 AND batch = ?2 RETURNING tries",
                params![p, batch as i64],
                |r| r.get::<_, i64>(0).map(|n| n as u64),
            )
        })
    }

    /// Landings still owed a post-land run: `(project, batch, commit)`, in landing order.
    pub fn postland_pending(&self) -> Result<Vec<(String, u64, String)>, StoreError> {
        self.read(|c| {
            let mut q = c.prepare(
                "SELECT project, batch, commit_sha FROM postland_pending ORDER BY project, batch",
            )?;
            let rows = q.query_map([], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?))
            })?;
            rows.collect()
        })
    }

    /// A task waits in its test step because the base is red the same way (one row per task).
    pub fn put_base_red(&self, w: &BaseRedWait) -> Result<(), StoreError> {
        let w = w.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO base_red(task, suite, kind, first_error, base, text, at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    w.task as i64,
                    w.suite,
                    w.kind,
                    w.first_error,
                    w.base,
                    w.text,
                    w.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    pub fn base_red(&self, task: u64) -> Result<Option<BaseRedWait>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT suite, kind, first_error, base, text, at_ms FROM base_red WHERE task = ?1",
                params![task as i64],
                |r| {
                    Ok(BaseRedWait {
                        task,
                        suite: r.get(0)?,
                        kind: r.get(1)?,
                        first_error: r.get(2)?,
                        base: r.get(3)?,
                        text: r.get(4)?,
                        at_ms: r.get::<_, i64>(5)? as u64,
                    })
                },
            )
            .optional()
        })
    }

    /// Every task now waiting because the base is red the same way, oldest first.
    pub fn base_reds(&self) -> Result<Vec<BaseRedWait>, StoreError> {
        self.read(|c| {
            let mut q = c.prepare(
                "SELECT task, suite, kind, first_error, base, text, at_ms FROM base_red ORDER BY at_ms, task",
            )?;
            let rows = q.query_map([], |r| {
                Ok(BaseRedWait {
                    task: r.get::<_, i64>(0)? as u64,
                    suite: r.get(1)?,
                    kind: r.get(2)?,
                    first_error: r.get(3)?,
                    base: r.get(4)?,
                    text: r.get(5)?,
                    at_ms: r.get::<_, i64>(6)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    pub fn clear_base_red(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute("DELETE FROM base_red WHERE task = ?1", params![task as i64])
                .map(|_| ())
        })
    }

    /// Delete the base-red rows of the tasks `keep` refuses (ended or unknown ones). Returns the
    /// tasks whose row went.
    pub fn prune_base_reds(
        &self,
        keep: impl Fn(u64) -> bool + Send + 'static,
    ) -> Result<Vec<u64>, StoreError> {
        self.write(move |c| {
            let tasks: Vec<i64> = {
                let mut q = c.prepare("SELECT task FROM base_red ORDER BY task")?;
                let rows = q.query_map([], |r| r.get::<_, i64>(0))?;
                rows.collect::<Result<_, _>>()?
            };
            let mut gone = vec![];
            for t in tasks {
                if !keep(t as u64) {
                    c.execute("DELETE FROM base_red WHERE task = ?1", params![t])?;
                    gone.push(t as u64);
                }
            }
            Ok(gone)
        })
    }

    pub fn put_explore_close(&self, c: &ExploreClose) -> Result<(), StoreError> {
        let c = c.clone();
        self.write(move |db| {
            db.execute(
                "INSERT OR REPLACE INTO explore_closes(task, kind, duplicate_of, evidence, deadline_ms, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    c.task as i64,
                    c.kind,
                    c.duplicate_of.map(|n| n as i64),
                    c.evidence,
                    c.deadline_ms as i64,
                    c.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    pub fn explore_closes(&self) -> Result<Vec<ExploreClose>, StoreError> {
        self.read(move |db| {
            let mut st = db.prepare(
                "SELECT task, kind, duplicate_of, evidence, deadline_ms, at_ms FROM explore_closes ORDER BY task",
            )?;
            let rows = st.query_map([], |r| {
                Ok(ExploreClose {
                    task: r.get::<_, i64>(0)? as u64,
                    kind: r.get(1)?,
                    duplicate_of: r.get::<_, Option<i64>>(2)?.map(|n| n as u64),
                    evidence: r.get(3)?,
                    deadline_ms: r.get::<_, i64>(4)? as u64,
                    at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    pub fn explore_close(&self, task: u64) -> Result<Option<ExploreClose>, StoreError> {
        Ok(self.explore_closes()?.into_iter().find(|c| c.task == task))
    }

    pub fn clear_explore_close(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |db| {
            db.execute(
                "DELETE FROM explore_closes WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// A diagnosis was submitted for `task`. Returns its id.
    pub fn add_diagnosis(
        &self,
        task: u64,
        verdict: &str,
        args: &str,
        status: &str,
        now_ms: u64,
        failed_at: u64,
    ) -> Result<u64, StoreError> {
        let (v, a, s) = (verdict.to_string(), args.to_string(), status.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO diagnoses(task, at_ms, verdict, args, status, failed_at) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![task as i64, now_ms as i64, v, a, s, failed_at as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// Like `add_diagnosis`, but the card is written in the same write: `card` gets the new id and
    /// returns the card text (or `None`). No read sees the row without its card.
    pub fn add_diagnosis_with_card(
        &self,
        task: u64,
        verdict: &str,
        args: &str,
        status: &str,
        (now_ms, failed_at): (u64, u64),
        card: impl FnOnce(u64) -> Option<String> + Send + 'static,
    ) -> Result<u64, StoreError> {
        let (v, a, s) = (verdict.to_string(), args.to_string(), status.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO diagnoses(task, at_ms, verdict, args, status, failed_at) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![task as i64, now_ms as i64, v, a, s, failed_at as i64],
            )?;
            let id = c.last_insert_rowid() as u64;
            if let Some(text) = card(id) {
                c.execute(
                    "UPDATE diagnoses SET card = ?2 WHERE id = ?1",
                    params![id as i64, text],
                )?;
            }
            Ok(id)
        })
    }

    /// One decision of the recovery entry point. Returns its id.
    pub fn add_recovery(
        &self,
        task: u64,
        cause: &str,
        decision: &str,
        why: &str,
        failed_at: u64,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (c, d, w) = (cause.to_string(), decision.to_string(), why.to_string());
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO recoveries(task, at_ms, cause, decision, why, failed_at) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![task as i64, now_ms as i64, c, d, w, failed_at as i64],
            )?;
            Ok(conn.last_insert_rowid() as u64)
        })
    }

    /// Change what a recovery row decided (a session that was started ends as `repaired`, ...).
    pub fn set_recovery(&self, id: u64, decision: &str, why: &str) -> Result<(), StoreError> {
        let (d, w) = (decision.to_string(), why.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE recoveries SET decision = ?2, why = ?3 WHERE id = ?1",
                params![id as i64, d, w],
            )
            .map(|_| ())
        })
    }

    /// The recovery decisions of a task (or of all tasks, `None`), oldest first.
    pub fn recoveries(&self, task: Option<u64>) -> Result<Vec<RecoveryRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, task, at_ms, cause, decision, why, failed_at FROM recoveries \
                 WHERE (?1 IS NULL OR task = ?1) ORDER BY id",
            )?;
            let rows = st.query_map(params![task.map(|t| t as i64)], |r| {
                Ok(RecoveryRow {
                    id: r.get::<_, i64>(0)? as u64,
                    task: r.get::<_, i64>(1)? as u64,
                    at_ms: r.get::<_, i64>(2)? as u64,
                    cause: r.get(3)?,
                    decision: r.get(4)?,
                    why: r.get(5)?,
                    failed_at: r.get::<_, i64>(6)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Keep the recovery brief of a task (replacing an older one).
    pub fn set_recovery_brief(
        &self,
        task: u64,
        brief: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let brief = brief.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO recovery_briefs(task, at_ms, brief) VALUES (?1,?2,?3)",
                params![task as i64, now_ms as i64, brief],
            )
            .map(|_| ())
        })
    }

    /// The recovery brief of a task and when it was written.
    pub fn recovery_brief(&self, task: u64) -> Result<Option<(String, u64)>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT brief, at_ms FROM recovery_briefs WHERE task = ?1",
                params![task as i64],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)),
            )
            .optional()
        })
    }

    /// Store the decision card of a diagnosis.
    pub fn set_diagnosis_card(&self, id: u64, card: &str) -> Result<(), StoreError> {
        let card = card.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE diagnoses SET card = ?2 WHERE id = ?1",
                params![id as i64, card],
            )
            .map(|_| ())
        })
    }

    /// Every diagnosis of a task (or of all tasks, `None`), oldest first.
    pub fn diagnoses(&self, task: Option<u64>) -> Result<Vec<DiagnosisRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, task, at_ms, verdict, args, status, decided_ms, card, failed_at FROM diagnoses \
                 WHERE (?1 IS NULL OR task = ?1) ORDER BY id",
            )?;
            let rows = st.query_map(params![task.map(|t| t as i64)], |r| {
                Ok(DiagnosisRow {
                    id: r.get::<_, i64>(0)? as u64,
                    task: r.get::<_, i64>(1)? as u64,
                    at_ms: r.get::<_, i64>(2)? as u64,
                    verdict: r.get(3)?,
                    args: r.get(4)?,
                    status: r.get(5)?,
                    decided_ms: r.get::<_, i64>(6)? as u64,
                    card: r.get(7)?,
                    failed_at: r.get::<_, i64>(8)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// `task` waits for `blocker` to land (a diagnosis' `wait_for`).
    pub fn add_diagnosis_wait(
        &self,
        task: u64,
        blocker: u64,
        diagnosis: u64,
        now_ms: u64,
        then: Option<&str>,
    ) -> Result<(), StoreError> {
        let then = then.map(str::to_string);
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO diagnosis_waits(task, blocker, diagnosis, at_ms, then_json) VALUES (?1,?2,?3,?4,?5)",
                params![task as i64, blocker as i64, diagnosis as i64, now_ms as i64, then],
            )
            .map(|_| ())
        })
    }

    /// Every wait: `(task, blocker, then)`, oldest first. `then` is the JSON of what to do when
    /// the blocker lands (`None`: the plain retry).
    pub fn diagnosis_waits(&self) -> Result<Vec<(u64, u64, Option<String>)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, blocker, then_json FROM diagnosis_waits ORDER BY at_ms, task",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            rows.collect()
        })
    }

    pub fn clear_diagnosis_wait(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM diagnosis_waits WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// Keep a deferred answer to a task's card (replacing an earlier one).
    pub fn set_deferred_answer(&self, r: &DeferredRow) -> Result<(), StoreError> {
        let r = r.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO deferred_answers(task, blocker, option, hash, diagnosis, who, context, status, why, at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    r.task as i64,
                    r.blocker as i64,
                    r.option as i64,
                    r.hash,
                    r.diagnosis as i64,
                    r.who,
                    r.context,
                    r.status,
                    r.why,
                    r.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    /// Keep a fact; it replaces the project's fact about the same question. Its id.
    pub fn add_fact(&self, r: &FactRow) -> Result<u64, StoreError> {
        let r = r.clone();
        self.write(move |c| {
            c.execute(
                "DELETE FROM project_facts WHERE project = ?1 AND (question = ?2 OR (?3 != '' AND qkey = ?3))",
                params![r.project, r.question, r.qkey],
            )?;
            c.execute(
                "INSERT INTO project_facts(project, text, answer, question, qkey, who, at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![r.project, r.text, r.answer, r.question, r.qkey, r.who, r.at_ms as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// A project's facts, newest first.
    pub fn facts(&self, project: &str) -> Result<Vec<FactRow>, StoreError> {
        let project = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, text, answer, question, qkey, who, at_ms FROM project_facts WHERE project = ?1 ORDER BY at_ms DESC, id DESC",
            )?;
            let rows = st.query_map(params![project], |r| {
                Ok(FactRow {
                    id: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    text: r.get(2)?,
                    answer: r.get(3)?,
                    question: r.get(4)?,
                    qkey: r.get(5)?,
                    who: r.get(6)?,
                    at_ms: r.get::<_, i64>(7)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Forget a project's fact. False if it has no fact of that id.
    pub fn remove_fact(&self, project: &str, id: u64) -> Result<bool, StoreError> {
        let project = project.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM project_facts WHERE project = ?1 AND id = ?2",
                params![project, id as i64],
            )
            .map(|n| n > 0)
        })
    }

    pub fn put_question_join(&self, r: &JoinRow, now_ms: u64) -> Result<(), StoreError> {
        let r = r.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO question_joins(task, hash, primary_task, primary_hash, at_ms) VALUES (?1,?2,?3,?4,?5)",
                params![r.task as i64, r.hash, r.primary as i64, r.primary_hash, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Every join, oldest first.
    pub fn question_joins(&self) -> Result<Vec<JoinRow>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, hash, primary_task, primary_hash FROM question_joins ORDER BY at_ms, task",
            )?;
            let rows = st.query_map([], |r| {
                Ok(JoinRow {
                    task: r.get::<_, i64>(0)? as u64,
                    hash: r.get(1)?,
                    primary: r.get::<_, i64>(2)? as u64,
                    primary_hash: r.get(3)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn clear_question_join(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM question_joins WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// Every deferred answer, oldest first.
    pub fn deferred_answers(&self) -> Result<Vec<DeferredRow>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, blocker, option, hash, diagnosis, who, context, status, why, at_ms FROM deferred_answers ORDER BY at_ms, task",
            )?;
            let rows = st.query_map([], |r| {
                Ok(DeferredRow {
                    task: r.get::<_, i64>(0)? as u64,
                    blocker: r.get::<_, i64>(1)? as u64,
                    option: r.get::<_, i64>(2)? as usize,
                    hash: r.get(3)?,
                    diagnosis: r.get::<_, i64>(4)? as u64,
                    who: r.get(5)?,
                    context: r.get(6)?,
                    status: r.get(7)?,
                    why: r.get(8)?,
                    at_ms: r.get::<_, i64>(9)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// The wait ran out: it stays, marked `ended` with why, until the owner answers or drops it.
    pub fn end_deferred_answer(&self, task: u64, why: &str) -> Result<(), StoreError> {
        let why = why.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE deferred_answers SET status = 'ended', why = ?2 WHERE task = ?1",
                params![task as i64, why],
            )
            .map(|_| ())
        })
    }

    pub fn clear_deferred_answer(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM deferred_answers WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// Replace the arguments a diagnosis keeps (a cause's list of tasks grows while it is open).
    pub fn set_diagnosis_args(&self, id: u64, args: &str) -> Result<(), StoreError> {
        let args = args.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE diagnoses SET args = ?2 WHERE id = ?1",
                params![id as i64, args],
            )
            .map(|_| ())
        })
    }

    pub fn set_diagnosis_status(
        &self,
        id: u64,
        status: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let s = status.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE diagnoses SET status = ?2, decided_ms = ?3 WHERE id = ?1",
                params![id as i64, s, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The daemon retried `task` by itself (s247).
    pub fn record_auto_retry(&self, task: u64, at_ms: u64, reason: &str) -> Result<(), StoreError> {
        let r = reason.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT INTO auto_retries(task, at_ms, reason) VALUES (?1,?2,?3)",
                params![task as i64, at_ms as i64, r],
            )
            .map(|_| ())
        })
    }

    /// The reasons of the failures the daemon retried `task` for since `since_ms`, oldest first.
    pub fn auto_retry_reasons_since(
        &self,
        task: u64,
        since_ms: u64,
    ) -> Result<Vec<String>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT reason FROM auto_retries WHERE task = ?1 AND at_ms >= ?2 ORDER BY at_ms",
            )?;
            let rows = st.query_map(params![task as i64, since_ms as i64], |r| r.get(0))?;
            rows.collect()
        })
    }

    /// The times the daemon retried `task` by itself since `since_ms`, oldest first.
    pub fn auto_retries_since(&self, task: u64, since_ms: u64) -> Result<Vec<u64>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT at_ms FROM auto_retries WHERE task = ?1 AND at_ms >= ?2 ORDER BY at_ms",
            )?;
            let rows = st.query_map(params![task as i64, since_ms as i64], |r| {
                Ok(r.get::<_, i64>(0)? as u64)
            })?;
            rows.collect()
        })
    }

    /// These tests of `suite` passed in a green run just now.
    pub fn note_passing(
        &self,
        suite: &str,
        tests: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), tests.to_vec());
        self.write(move |c| {
            {
                let mut st = c.prepare(
                    "INSERT INTO seen_passing(suite, test, at) VALUES (?1,?2,?3)
                     ON CONFLICT(suite, test) DO UPDATE SET at = excluded.at",
                )?;
                for name in &t {
                    st.execute(params![s, name, now_ms as i64])?;
                }
            }
            Ok(())
        })
    }

    /// Has `suite` been seen to pass `test`, in a green run or at a base?
    pub fn seen_passing(&self, suite: &str, test: &str) -> Result<bool, StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.read(move |c| {
            let green: Option<i64> = c
                .query_row(
                    "SELECT at FROM seen_passing WHERE suite = ?1 AND test = ?2",
                    params![s, t],
                    |r| r.get(0),
                )
                .optional()?;
            if green.is_some() {
                return Ok(true);
            }
            // A name the base listed and did not fail.
            let mut st = c.prepare("SELECT failing, names FROM baselines WHERE suite = ?1")?;
            let rows = st.query_map(params![s], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (failing, names) = row?;
                if names.lines().any(|n| n == t) && !failing.lines().any(|n| n == t) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// `(suite, test, task, at_ms)` for every flake since `since_ms` that was not on the
    /// recording task's own test: the rows an automatic quarantine counts (#2390). Flakes at
    /// the base are counted by commit instead ([`Store::base_flaky_since`]).
    pub fn flaky_tasks_since(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(String, String, u64, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, task, at FROM flaky \
                 WHERE at >= ?1 AND own = 0 AND base_commit IS NULL ORDER BY id",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// `(suite, test, at_ms)` of every flake since `since_ms` that was on the recording task's
    /// own test (#2390). They are never counted; the earliest one of a test says it was the
    /// change that made it flaky.
    pub fn own_flaky_since(&self, since_ms: u64) -> Result<Vec<(String, String, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, at FROM flaky WHERE at >= ?1 AND own = 1 ORDER BY id",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.collect()
        })
    }

    /// Record a flake. `own`: the test belongs to the recording task's change (it added,
    /// changed or selected it): such a row never counts toward an automatic quarantine (#2390).
    pub fn record_flaky(
        &self,
        suite: &str,
        test: &str,
        task: u64,
        now_ms: u64,
        own: bool,
    ) -> Result<(), StoreError> {
        self.record_flaky_in(suite, test, task, None, now_ms, own)
    }

    /// As [`Store::record_flaky`], with the project the flake was seen in.
    pub fn record_flaky_in(
        &self,
        suite: &str,
        test: &str,
        task: u64,
        project: Option<&str>,
        now_ms: u64,
        own: bool,
    ) -> Result<(), StoreError> {
        let (s, t, p) = (
            suite.to_string(),
            test.to_string(),
            project.map(str::to_string),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO flaky(at, suite, test, task, project, own) VALUES (?1,?2,?3,?4,?5,?6)",
                params![now_ms as i64, s, t, task as i64, p, own as i64],
            )
            .map(|_| ())
        })
    }

    /// Record that `test` was red at the base `commit` and passed when run alone (#4448):
    /// a flaky row with task 0, with what the failing run printed.
    pub fn record_base_flaky(
        &self,
        suite: &str,
        test: &str,
        commit: &str,
        project: &str,
        output: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let [s, t, c_, p, o] = [suite, test, commit, project, output].map(str::to_string);
        self.write(move |c| {
            c.execute(
                "INSERT INTO flaky(at, suite, test, task, project, own, base_commit, base_output) \
                 VALUES (?1,?2,?3,0,?4,0,?5,?6)",
                params![now_ms as i64, s, t, p, c_, o],
            )
            .map(|_| ())
        })
    }

    /// `(suite, test, commit, at_ms)` of every flake at the base since `since_ms`.
    /// The flaky sightings of a project's tests since `since_ms`, those of a task's own change
    /// apart: `(suite, test, rows)`, most first.
    pub fn flaky_sightings_since(
        &self,
        project: &str,
        since_ms: u64,
    ) -> Result<Vec<(String, String, u64)>, StoreError> {
        let project = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, COUNT(*) AS n FROM flaky \
                 WHERE project = ?1 AND at >= ?2 AND own = 0 \
                 GROUP BY suite, test ORDER BY n DESC, suite, test",
            )?;
            let rows = st.query_map(params![project, since_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.collect()
        })
    }

    pub fn base_flaky_since(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(String, String, String, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, base_commit, at FROM flaky \
                 WHERE at >= ?1 AND base_commit IS NOT NULL ORDER BY id",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64))
            })?;
            rows.collect()
        })
    }

    /// Delete the flaky rows of every step run (same task and suite within one minute) that holds more than
    /// `limit` rows: a shard that died is not that many flaky tests (task 3433). Returns the
    /// number of rows deleted.
    pub fn delete_mass_flaky(&self, limit: usize) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM flaky WHERE (task, suite, at / 60000) IN \
                 (SELECT task, suite, at / 60000 FROM flaky \
                  GROUP BY task, suite, at / 60000 HAVING COUNT(*) > ?1)",
                params![limit as i64],
            )
        })
    }

    /// `(suite, test, at_ms, task, project)` for every flake since `since_ms`; the project is
    /// `None` on rows recorded before it was stored.
    #[allow(clippy::type_complexity)]
    pub fn flaky_since_with_project(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(String, String, u64, u64, Option<String>)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, at, task, project FROM flaky WHERE at >= ?1 ORDER BY id",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                    r.get(4)?,
                ))
            })?;
            rows.collect()
        })
    }

    /// Note that `test` failed on every run of `task`'s test step. Once per task and test: a
    /// retry of the same task adds nothing.
    pub fn record_persistent_red(
        &self,
        suite: &str,
        test: &str,
        task: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO persistent_red(suite, test, task, at) VALUES (?1,?2,?3,?4)",
                params![s, t, task as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The different tasks in which `test` failed on every run since `since_ms`.
    pub fn persistent_red_tasks(
        &self,
        suite: &str,
        test: &str,
        since_ms: u64,
    ) -> Result<Vec<u64>, StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT DISTINCT task FROM persistent_red WHERE suite = ?1 AND test = ?2 AND at >= ?3 ORDER BY task",
            )?;
            let rows = st.query_map(params![s, t, since_ms as i64], |r| {
                Ok(r.get::<_, i64>(0)? as u64)
            })?;
            rows.collect()
        })
    }

    /// `(suite, test, at_ms)` for every persistent red since `since_ms`, newest first.
    pub fn persistent_reds_since(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(String, String, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, MAX(at) FROM persistent_red WHERE at >= ?1 GROUP BY suite, test ORDER BY MAX(at) DESC LIMIT 20",
            )?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.collect()
        })
    }

    /// `(suite, test, task, at_ms)` for the persistent reds since `since_ms` recorded by one of
    /// `tasks`, newest first; `task` is the latest recording one. The 20-row cap applies after
    /// the filter, so other projects' rows cannot push these out.
    pub fn persistent_reds_since_for(
        &self,
        since_ms: u64,
        tasks: &[u64],
    ) -> Result<Vec<(String, String, u64, u64)>, StoreError> {
        if tasks.is_empty() {
            return Ok(vec![]);
        }
        // Task ids are integers, so the list is safe to write into the statement.
        let list: Vec<String> = tasks.iter().map(u64::to_string).collect();
        let sql = format!(
            "SELECT suite, test, task, MAX(at) FROM persistent_red WHERE at >= ?1 AND task IN ({}) GROUP BY suite, test ORDER BY MAX(at) DESC LIMIT 20",
            list.join(",")
        );
        self.read(move |c| {
            let mut st = c.prepare(&sql)?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// `(suite, test, at_ms)` for every flake since `since_ms`.
    pub fn flaky_since(&self, since_ms: u64) -> Result<Vec<(String, String, u64)>, StoreError> {
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT suite, test, at FROM flaky WHERE at >= ?1 ORDER BY id")?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.collect()
        })
    }

    /// `(suite, test, at_ms, task)` for every flake since `since_ms`.
    pub fn flaky_since_by_task(
        &self,
        since_ms: u64,
    ) -> Result<Vec<(String, String, u64, u64)>, StoreError> {
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT suite, test, at, task FROM flaky WHERE at >= ?1 ORDER BY id")?;
            let rows = st.query_map(params![since_ms as i64], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                ))
            })?;
            rows.collect()
        })
    }

    /// Record a debt: something skipped by force. `scope` is `suite:NAME` or
    /// `step:NAME`. Returns its id.
    #[allow(clippy::too_many_arguments)]
    pub fn add_debt(
        &self,
        task: u64,
        project: &str,
        scope: &str,
        reason: &str,
        owner: &str,
        deferred: bool,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (p, s, r, o) = (
            project.to_string(),
            scope.to_string(),
            reason.to_string(),
            owner.to_string(),
        );
        let id = self.write(move |c| {
            c.execute(
                "INSERT INTO debts(at, task, project, scope, reason, owner, deferred, status) VALUES (?1,?2,?3,?4,?5,?6,?7,'open')",
                params![now_ms as i64, task as i64, p, s, r, o, i64::from(deferred)],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })?;
        self.debts_changed();
        Ok(id)
    }

    /// Record what debt `id` owes and the head commit of its task at the skip.
    pub fn set_debt_owed(&self, id: u64, owed: &str, head: &str) -> Result<(), StoreError> {
        let (o, h) = (owed.to_string(), head.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE debts SET owed = ?2, head = ?3 WHERE id = ?1",
                params![id as i64, o, h],
            )?;
            Ok(())
        })
    }

    /// Every open debt as `(id, task, scope)`, oldest first. The table is read again only after
    /// a debt was added, paid, mooted or waived: the pollers that ask whether a task's testing
    /// is skipped (every waiting check, every tick) share one read instead of each taking the
    /// read connection.
    pub fn open_debt_scopes(&self) -> Result<OpenDebts, StoreError> {
        Ok(Arc::clone(&self.open_debt_snapshot()?.scopes))
    }

    /// Include reasons so landing-only pauses can be recognized without another query.
    pub fn open_debt_snapshot(&self) -> Result<Arc<OpenDebtSnapshot>, StoreError> {
        let epoch = self.shared.debt_epoch.load(Ordering::SeqCst);
        let mut slot = self
            .shared
            .open_debts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((at, rows)) = slot.as_ref() {
            if *at == epoch {
                return Ok(Arc::clone(rows));
            }
        }
        self.shared.open_debt_reads.fetch_add(1, Ordering::SeqCst);
        let debts = self.debts(None, true)?;
        let (scopes, reasons) = debts
            .into_iter()
            .map(|d| ((d.id, d.task, d.scope), (d.id, d.reason)))
            .unzip();
        let rows = Arc::new(OpenDebtSnapshot {
            scopes: Arc::new(scopes),
            reasons,
        });
        *slot = Some((epoch, Arc::clone(&rows)));
        Ok(rows)
    }

    /// How many times [`Store::open_debt_scopes`] read the table (for tests).
    pub fn open_debt_reads(&self) -> u64 {
        self.shared.open_debt_reads.load(Ordering::SeqCst)
    }

    fn debts_changed(&self) {
        self.shared.debt_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// `(id, at, task, project, scope, reason, owner, deferred, status)`.
    #[allow(clippy::type_complexity)]
    pub fn debts(&self, task: Option<u64>, open_only: bool) -> Result<Vec<DebtRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT {DEBT_COLS} FROM debts
                 WHERE (?1 IS NULL OR task = ?1) AND (?2 = 0 OR status = 'open') ORDER BY id"
            ))?;
            let rows = st.query_map(
                params![task.map(|t| t as i64), i64::from(open_only)],
                debt_row,
            )?;
            rows.collect()
        })
    }

    /// One debt by id, whatever its status; `None` when there is no such debt. A single-row
    /// read for callers that poll one debt (a waiting payment), instead of loading every row.
    pub fn debt(&self, id: u64) -> Result<Option<DebtRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!("SELECT {DEBT_COLS} FROM debts WHERE id = ?1"))?;
            let mut rows = st.query_map(params![id as i64], debt_row)?;
            rows.next().transpose()
        })
    }

    // ---- landing (Stage 14) ----

    pub fn add_batch(&self, project: &str, tasks: &str, now_ms: u64) -> Result<u64, StoreError> {
        let (p, t) = (project.to_string(), tasks.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO batches(project, at, phase, tasks) VALUES (?1,?2,'forming',?3)",
                params![p, now_ms as i64, t],
            )?;
            let id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO batch_phases(batch, phase, at) VALUES (?1,'forming',?2)",
                params![id, now_ms as i64],
            )?;
            Ok(id as u64)
        })
    }

    /// Record the base tip a batch was promoted onto.
    pub fn set_batch_base(&self, id: u64, base_tip: &str) -> Result<(), StoreError> {
        let b = base_tip.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE batches SET base_tip=?2 WHERE id=?1",
                params![id as i64, b],
            )
            .map(|_| ())
        })
    }

    /// Keep the one row a batch has in the revert log, replacing an earlier one.
    pub fn put_revert(&self, row: &RevertRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO revert_log(batch, project, at, action, red_sha, revert, detail)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![r.batch as i64, r.project, r.at as i64, r.action, r.red_sha, r.revert, r.detail],
            )
            .map(|_| ())
        })
    }

    /// Drop a batch's row: a revert that was about to be pushed and was not.
    pub fn clear_revert(&self, batch: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM revert_log WHERE batch = ?1",
                params![batch as i64],
            )
            .map(|_| ())
        })
    }

    /// A project's revert log, oldest batch first.
    pub fn reverts(&self, project: &str) -> Result<Vec<RevertRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT batch, project, at, action, red_sha, revert, detail FROM revert_log
                 WHERE project = ?1 ORDER BY batch",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok(RevertRow {
                    batch: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                    action: r.get(3)?,
                    red_sha: r.get(4)?,
                    revert: r.get(5)?,
                    detail: r.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Record the verification round a batch is in.
    pub fn set_batch_round(&self, id: u64, round: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE batches SET round=?2 WHERE id=?1",
                params![id as i64, round as i64],
            )
            .map(|_| ())
        })
    }

    /// Mark a batch as having gone red in its first verification round (#3021).
    pub fn set_batch_went_red(&self, id: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE batches SET went_red=1 WHERE id=?1",
                params![id as i64],
            )
            .map(|_| ())
        })
    }

    /// Take the red mark back: the red was the base's own, not the batch's (#3134).
    pub fn clear_batch_went_red(&self, id: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE batches SET went_red=0 WHERE id=?1",
                params![id as i64],
            )
            .map(|_| ())
        })
    }

    /// The outcomes of the project's newest `limit` batches that went red or landed, oldest
    /// first: `true` went red (#3021).
    pub fn recent_batch_outcomes(
        &self,
        project: &str,
        limit: u32,
    ) -> Result<Vec<bool>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT went_red FROM batches
                 WHERE project = ?1 AND (went_red = 1 OR phase = 'landed')
                 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![p, limit], |r| Ok(r.get::<_, i64>(0)? != 0))?;
            let mut v: Vec<bool> = rows.collect::<Result<_, _>>()?;
            v.reverse();
            Ok(v)
        })
    }

    /// Every recorded phase entry of the project's newest `limit` batches, oldest first
    /// within a batch.
    pub fn batch_phases(
        &self,
        project: &str,
        limit: u32,
    ) -> Result<Vec<BatchPhaseRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT batch, phase, at FROM batch_phases WHERE batch IN
                 (SELECT id FROM batches WHERE project = ?1 ORDER BY id DESC LIMIT ?2)
                 ORDER BY batch, rowid",
            )?;
            let rows = st.query_map(params![p, limit], |r| {
                Ok(BatchPhaseRow {
                    batch: r.get::<_, i64>(0)? as u64,
                    phase: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Move a batch to a phase and record what is known so far. `finished`
    /// stamps the end.
    #[allow(clippy::too_many_arguments)]
    pub fn set_batch(
        &self,
        id: u64,
        phase: &str,
        landed: &str,
        parked: &str,
        note: &str,
        head: &str,
        finished: bool,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (ph, l, pk, n, h) = (
            phase.to_string(),
            landed.to_string(),
            parked.to_string(),
            note.to_string(),
            head.to_string(),
        );
        self.write(move |c| {
            let last: Option<String> = c
                .query_row(
                    "SELECT phase FROM batch_phases WHERE batch=?1 ORDER BY rowid DESC LIMIT 1",
                    params![id as i64],
                    |r| r.get(0),
                )
                .ok();
            if last.as_deref() != Some(ph.as_str()) {
                c.execute(
                    "INSERT INTO batch_phases(batch, phase, at) VALUES (?1,?2,?3)",
                    params![id as i64, ph, now_ms as i64],
                )?;
            }
            c.execute(
                "UPDATE batches SET phase=?2, landed=?3, parked=?4, note=?5, head=?6,
                 finished_at = CASE WHEN ?7 THEN ?8 ELSE finished_at END WHERE id=?1",
                params![id as i64, ph, l, pk, n, h, finished, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    // ---- landing steps (#2657) ----

    /// Enter a landing step. The caller ends the one before it with [`Store::end_batch_step`].
    pub fn add_batch_step(
        &self,
        batch: u64,
        step: &str,
        round: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let s = step.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT INTO batch_steps(batch, step, round, entered_at) VALUES (?1,?2,?3,?4)",
                params![batch as i64, s, round as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// End the batch's open step (there is at most one) with `outcome`. Returns the step that
    /// was open and its round.
    pub fn end_batch_step(
        &self,
        batch: u64,
        outcome: &str,
        now_ms: u64,
    ) -> Result<Option<(String, u64)>, StoreError> {
        let o = outcome.to_string();
        self.write(move |c| {
            let open: Option<(String, i64)> = c
                .query_row(
                    "SELECT step, round FROM batch_steps WHERE batch=?1 AND left_at IS NULL
                     ORDER BY rowid DESC LIMIT 1",
                    params![batch as i64],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            c.execute(
                "UPDATE batch_steps SET left_at=?3, outcome=?2 WHERE batch=?1 AND left_at IS NULL",
                params![batch as i64, o, now_ms as i64],
            )?;
            Ok(open.map(|(s, r)| (s, r as u64)))
        })
    }

    /// Record which of the batch's optional steps do not apply: `skipped` entries replace any
    /// earlier ones, so a later round decides again.
    pub fn set_batch_plan(
        &self,
        batch: u64,
        round: u64,
        skipped: &[&str],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let sk: Vec<String> = skipped.iter().map(|s| s.to_string()).collect();
        self.write(move |c| {
            c.execute(
                "DELETE FROM batch_steps WHERE batch=?1 AND outcome='skipped'",
                params![batch as i64],
            )?;
            for s in sk {
                c.execute(
                    "INSERT INTO batch_steps(batch, step, round, entered_at, left_at, outcome)
                     VALUES (?1,?2,?3,?4,?4,'skipped')",
                    params![batch as i64, s, round as i64, now_ms as i64],
                )?;
            }
            Ok(())
        })
    }

    /// Every step entry of one batch, in the order they were made.
    pub fn batch_steps(&self, batch: u64) -> Result<Vec<BatchStepRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT batch, step, round, entered_at, left_at, outcome FROM batch_steps
                 WHERE batch = ?1 ORDER BY rowid",
            )?;
            let rows = st.query_map(params![batch as i64], batch_step_row)?;
            rows.collect()
        })
    }

    /// Every step entry of the project's newest `limit` batches, oldest first within a batch.
    pub fn project_batch_steps(
        &self,
        project: &str,
        limit: u32,
    ) -> Result<Vec<BatchStepRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT batch, step, round, entered_at, left_at, outcome FROM batch_steps
                 WHERE batch IN (SELECT id FROM batches WHERE project = ?1 ORDER BY id DESC LIMIT ?2)
                 ORDER BY batch, rowid",
            )?;
            let rows = st.query_map(params![p, limit], batch_step_row)?;
            rows.collect()
        })
    }

    /// The batches with a step open: a batch in its post-land tier has a finished row but is
    /// still live.
    pub fn batches_with_open_step(&self) -> Result<Vec<u64>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT DISTINCT batch FROM batch_steps WHERE left_at IS NULL ORDER BY batch",
            )?;
            let rows = st.query_map([], |r| Ok(r.get::<_, i64>(0)? as u64))?;
            rows.collect()
        })
    }

    /// The daemon left these batches: end their open step as interrupted and, for a batch that
    /// is not coming back, enter `ended` with `ending`.
    fn close_steps_in(
        c: &rusqlite::Connection,
        batch: u64,
        ending: Option<&str>,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        c.execute(
            "UPDATE batch_steps SET left_at=?2, outcome='interrupted' WHERE batch=?1 AND left_at IS NULL",
            params![batch as i64, now_ms as i64],
        )?;
        if let Some(e) = ending {
            let has: i64 = c.query_row(
                "SELECT COUNT(*) FROM batch_steps WHERE batch=?1 AND step='ended'",
                params![batch as i64],
                |r| r.get(0),
            )?;
            if has == 0 {
                c.execute(
                    "INSERT INTO batch_steps(batch, step, round, entered_at, left_at, outcome)
                     VALUES (?1,'ended',(SELECT COALESCE(MAX(round),0) FROM batch_steps WHERE batch=?1),?2,?2,?3)",
                    params![batch as i64, now_ms as i64, e],
                )?;
            }
        }
        Ok(())
    }

    /// Newest first.
    pub fn batches(&self, project: Option<&str>, limit: u32) -> Result<Vec<BatchRow>, StoreError> {
        let p = project.map(String::from);
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, at, finished_at, phase, tasks, landed, parked, note, head, round,
                 base_tip FROM batches WHERE (?1 IS NULL OR project = ?1) ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![p, limit], |r| {
                Ok(BatchRow {
                    id: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                    finished_at: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                    phase: r.get(4)?,
                    tasks: r.get(5)?,
                    landed: r.get(6)?,
                    parked: r.get(7)?,
                    note: r.get(8)?,
                    head: r.get(9)?,
                    round: r.get::<_, i64>(10)? as u64,
                    base_tip: r.get(11)?,
                })
            })?;
            rows.collect()
        })
    }

    /// One batch by id.
    pub fn batch(&self, id: u64) -> Result<Option<BatchRow>, StoreError> {
        self.batches_page(None, Some(id + 1), 1)
            .map(|v| v.into_iter().find(|b| b.id == id))
    }

    /// A page of batches, newest first: those of `project` (all when `None`) with an id below
    /// `before` (no bound when `None`), at most `limit`. Finished ones are included.
    pub fn batches_page(
        &self,
        project: Option<&str>,
        before: Option<u64>,
        limit: u32,
    ) -> Result<Vec<BatchRow>, StoreError> {
        let p = project.map(String::from);
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, at, finished_at, phase, tasks, landed, parked, note, head, round,
                 base_tip FROM batches WHERE (?1 IS NULL OR project = ?1) AND (?2 IS NULL OR id < ?2)
                 ORDER BY id DESC LIMIT ?3",
            )?;
            let rows = st.query_map(params![p, before.map(|b| b as i64), limit], |r| {
                Ok(BatchRow {
                    id: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                    finished_at: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                    phase: r.get(4)?,
                    tasks: r.get(5)?,
                    landed: r.get(6)?,
                    parked: r.get(7)?,
                    note: r.get(8)?,
                    head: r.get(9)?,
                    round: r.get::<_, i64>(10)? as u64,
                    base_tip: r.get(11)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Every phase one batch entered, in order.
    pub fn batch_phase_rows(&self, batch: u64) -> Result<Vec<BatchPhaseRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT batch, phase, at FROM batch_phases WHERE batch = ?1 ORDER BY rowid",
            )?;
            let rows = st.query_map(params![batch as i64], |r| {
                Ok(BatchPhaseRow {
                    batch: r.get::<_, i64>(0)? as u64,
                    phase: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// One `meta` value.
    pub fn meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let key = key.to_string();
        self.read(move |c| {
            c.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
        })
    }

    /// Read and rewrite one `meta` value on the writer, so two callers cannot miss each
    /// other's change. `None` from `edit` leaves the value as it is.
    pub fn edit_meta(
        &self,
        key: &str,
        edit: impl FnOnce(Option<String>) -> Option<String> + Send + 'static,
    ) -> Result<(), StoreError> {
        let key = key.to_string();
        self.write(move |c| {
            let old: Option<String> = c
                .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(new) = edit(old) {
                c.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
                    params![key, new],
                )?;
            }
            Ok(())
        })
    }

    /// Read the reporting payloads for a batch's named failures.
    pub fn batch_red_tests(&self, batch: u64) -> Result<Vec<String>, StoreError> {
        self.read(move |c| batch_red_test_details(c, batch))
    }

    /// Merge reporting payloads on the writer so concurrent runs cannot lose each other's evidence.
    pub fn edit_batch_red_tests(
        &self,
        batch: u64,
        edit: impl FnOnce(Vec<String>) -> Vec<(String, String, String)> + Send + 'static,
    ) -> Result<(), StoreError> {
        self.write(move |c| {
            let rows = edit(batch_red_test_details(c, batch)?);
            {
                let mut put = c.prepare(
                    "INSERT INTO batch_red_tests(batch, suite, name, detail) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(batch, suite, name) DO UPDATE SET detail = excluded.detail",
                )?;
                for (suite, name, detail) in rows {
                    put.execute(params![batch as i64, suite, name, detail])?;
                }
            }
            Ok(())
        })
    }

    /// Record one run of a batch's split search: the tasks it held and whether it was red. Returns its index.
    pub fn add_batch_split(
        &self,
        batch: u64,
        round: u64,
        tasks: &[u64],
        red: bool,
        why: &str,
        now_ms: u64,
    ) -> Result<u32, StoreError> {
        let t = tasks
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let why = why.to_string();
        self.write(move |c| {
            c.query_row(
                "INSERT INTO batch_splits(batch, round, seq, tasks, red, why, at)
                 VALUES (?1, ?2, (SELECT COUNT(*) FROM batch_splits WHERE batch = ?1), ?3, ?4, ?5, ?6) RETURNING seq",
                params![batch as i64, round as i64, t, i64::from(red), why, now_ms as i64],
                |r| r.get(0),
            )
        })
    }

    /// Batches split and probes recorded for the report's batch window.
    pub fn batch_split_counts(
        &self,
        project: Option<&str>,
        from: u64,
        to: u64,
    ) -> Result<(u64, u64), StoreError> {
        let project = project.map(str::to_owned);
        self.read(move |c| {
            c.query_row(
                "SELECT COUNT(DISTINCT b.id), COUNT(*)
             FROM batch_splits s JOIN batches b ON b.id = s.batch
             WHERE b.at >= ?1 AND b.at < ?2 AND (?3 IS NULL OR b.project = ?3)",
                params![from as i64, to as i64, project],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
            )
        })
    }

    /// A batch's split runs in the order they finished.
    pub fn batch_splits(&self, batch: u64) -> Result<Vec<BatchSplitRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT round, seq, tasks, red, why, at FROM batch_splits WHERE batch = ?1 ORDER BY seq",
            )?;
            let rows = st.query_map(params![batch as i64], |r| {
                Ok(BatchSplitRow {
                    round: r.get::<_, i64>(0)? as u64,
                    seq: r.get::<_, i64>(1)? as u64,
                    tasks: r
                        .get::<_, String>(2)?
                        .split(',')
                        .filter_map(|x| x.parse().ok())
                        .collect(),
                    red: r.get::<_, i64>(3)? != 0,
                    why: r.get(4)?,
                    at: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// When the task first joined the queue for this landing run: `now_ms` is recorded the
    /// first time and the recorded time is returned every time after.
    pub fn first_landing_submit(
        &self,
        task: u64,
        run: u64,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO landing_submitted(task, run, at_ms) VALUES (?1,?2,?3)",
                params![task as i64, run as i64, now_ms as i64],
            )?;
            c.query_row(
                "SELECT at_ms FROM landing_submitted WHERE task = ?1 AND run = ?2",
                params![task as i64, run as i64],
                |r| r.get::<_, i64>(0).map(|t| t as u64),
            )
        })
    }

    /// Keep what a batch verification run found, for the exact base tip, task heads and
    /// filter (s705). `tasks` is the sorted `id@head` list made by [`batch_run_key`].
    #[allow(clippy::too_many_arguments)]
    pub fn put_batch_run(
        &self,
        project: &str,
        base: &str,
        tasks: &str,
        filter: &str,
        green: bool,
        detail: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, b, t, f, d) = (
            project.to_string(),
            base.to_string(),
            tasks.to_string(),
            filter.to_string(),
            detail.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO batch_runs(project, base, tasks, filter, green, detail, at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![p, b, t, f, green as i64, d, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// `(green, detail)` of a recorded run of exactly this base, tasks and filter.
    pub fn batch_run(
        &self,
        project: &str,
        base: &str,
        tasks: &str,
        filter: &str,
    ) -> Result<Option<(bool, String)>, StoreError> {
        let (p, b, t, f) = (
            project.to_string(),
            base.to_string(),
            tasks.to_string(),
            filter.to_string(),
        );
        self.read(move |c| {
            c.query_row(
                "SELECT green, detail FROM batch_runs WHERE project = ?1 AND base = ?2 AND tasks = ?3 AND filter = ?4",
                params![p, b, t, f],
                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, String>(1)?)),
            )
            .optional()
        })
    }

    /// Forget every red run of `project` whose task key includes `task` (at any head), and say
    /// how many went. Greens stay. The id is matched whole inside the `id@head,id@head` key made
    /// by [`batch_run_key`]: `#84` does not match `#841`.
    pub fn forget_red_batch_runs(&self, project: &str, task: u64) -> Result<usize, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            let rows: Vec<(String, String, String, String)> = {
                let mut st = c.prepare(
                    "SELECT base, tasks, filter, project FROM batch_runs WHERE project = ?1 AND green = 0",
                )?;
                let rows = st.query_map(params![p], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
                rows.collect::<Result<_, _>>()?
            };
            let mut gone = 0;
            for (base, tasks, filter, project) in rows {
                let includes = tasks
                    .split(',')
                    .any(|e| e.split('@').next().and_then(|i| i.parse::<u64>().ok()) == Some(task));
                if includes {
                    gone += c.execute(
                        "DELETE FROM batch_runs WHERE project = ?1 AND base = ?2 AND tasks = ?3 AND filter = ?4",
                        params![project, base, tasks, filter],
                    )?;
                }
            }
            Ok(gone)
        })
    }

    /// Forget every red run kept over exactly this base and task key, whatever its filter. A
    /// batch whose CI could not verify it (jobs that never got a runner) calls this, so a later
    /// batch over the same heads runs CI again and no earlier red of the same batch is reused.
    pub fn forget_red_batch_runs_over(
        &self,
        project: &str,
        base: &str,
        tasks: &str,
    ) -> Result<usize, StoreError> {
        let (p, b, t) = (project.to_string(), base.to_string(), tasks.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM batch_runs WHERE project = ?1 AND base = ?2 AND tasks = ?3 AND green = 0",
                params![p, b, t],
            )
        })
    }

    /// Runs older than `before_ms` are forgotten.
    pub fn prune_batch_runs(&self, before_ms: u64) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM batch_runs WHERE at_ms < ?1",
                params![before_ms as i64],
            )
        })
    }

    /// Say `message` on the stored progress of these tasks' step runs (a batch that stopped).
    pub fn set_progress_message(&self, tasks: &[u64], message: &str) -> Result<(), StoreError> {
        let (t, m) = (tasks.to_vec(), message.to_string());
        self.write(move |c| {
            for task in t {
                c.execute(
                    "UPDATE step_progress SET message = ?2 WHERE task = ?1",
                    params![task as i64, m],
                )?;
            }
            Ok(())
        })
    }

    /// Mark the batches a dead daemon left unfinished as abandoned. Returns their ids.
    pub fn abandon_batches(&self, project: &str, now_ms: u64) -> Result<Vec<u64>, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            let mut st = c.prepare("SELECT id FROM batches WHERE project=?1 AND finished_at IS NULL")?;
            let ids: Vec<u64> = st
                .query_map(params![p], |r| Ok(r.get::<_, i64>(0)? as u64))?
                .collect::<Result<_, _>>()?;
            c.execute(
                "UPDATE batches SET phase='abandoned', note='the daemon restarted; its tasks were queued again', finished_at=?2
                 WHERE project=?1 AND finished_at IS NULL",
                params![p, now_ms as i64],
            )?;
            for id in &ids {
                Self::close_steps_in(c, *id, Some("abandoned"), now_ms)?;
            }
            Ok(ids)
        })
    }

    /// Keep what a batch in its first verification needs to be reopened after a restart:
    /// `heads` is `task:head` pairs, comma separated, in landing order.
    pub fn put_batch_resume(
        &self,
        batch: u64,
        project: &str,
        heads: &str,
        base: &str,
        slot: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, h, b) = (project.to_string(), heads.to_string(), base.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO batch_resume(batch, project, heads, base, slot, at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![batch as i64, p, h, b, slot as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// What [`Store::put_batch_resume`] kept for a batch.
    pub fn batch_resume(&self, batch: u64) -> Result<Option<ResumeRow>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT heads, base, slot FROM batch_resume WHERE batch = ?1",
                params![batch as i64],
                |r| {
                    Ok(ResumeRow {
                        heads: r.get(0)?,
                        base: r.get(1)?,
                        slot: r.get::<_, i64>(2)? as u64,
                    })
                },
            )
            .optional()
        })
    }

    /// Keep the CI ref, floor and run a batch waits on for the commit `sha` (#2616), so a batch
    /// reopened after a restart finds the run again. `run` is empty until the trigger names it.
    pub fn put_batch_ci(
        &self,
        batch: u64,
        sha: &str,
        ref_name: &str,
        floor: u64,
        run: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, n, r) = (sha.to_string(), ref_name.to_string(), run.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO batch_ci(batch, sha, ref_name, floor, run, at) VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(batch, sha) DO UPDATE SET
                    ref_name = excluded.ref_name, floor = excluded.floor,
                    run = excluded.run, at = excluded.at",
                params![batch as i64, s, n, floor as i64, r, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Keep how many reruns the CI wait of the batch's commit `sha` has made and which run
    /// attempts it asked for (#3800). Nothing without a [`Store::put_batch_ci`] record.
    pub fn put_batch_ci_reruns(
        &self,
        batch: u64,
        sha: &str,
        reruns: u32,
        asked: &str,
    ) -> Result<(), StoreError> {
        let (s, a) = (sha.to_string(), asked.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE batch_ci SET reruns = ?3, asked = ?4 WHERE batch = ?1 AND sha = ?2",
                params![batch as i64, s, reruns, a],
            )
            .map(|_| ())
        })
    }

    /// What [`Store::put_batch_ci`] kept for the batch's commit `sha`.
    pub fn batch_ci(&self, batch: u64, sha: &str) -> Result<Option<CiRecord>, StoreError> {
        let s = sha.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT ref_name, floor, run, reruns, asked FROM batch_ci WHERE batch = ?1 AND sha = ?2",
                params![batch as i64, s],
                |r| {
                    Ok(CiRecord {
                        ref_name: r.get(0)?,
                        floor: r.get::<_, i64>(1)? as u64,
                        run: r.get(2)?,
                        reruns: r.get(3)?,
                        asked: r.get(4)?,
                    })
                },
            )
            .optional()
        })
    }

    /// Replace the members a batch held back (kind `deferred` or `ejected`), with the files and
    /// the batch-mates they conflict with (#2616).
    pub fn put_batch_held_back(&self, batch: u64, rows: &[HeldBackRow]) -> Result<(), StoreError> {
        let rows = rows.to_vec();
        self.write(move |c| {
            c.execute(
                "DELETE FROM batch_held_back WHERE batch = ?1",
                params![batch as i64],
            )?;
            for r in &rows {
                c.execute(
                    "INSERT OR REPLACE INTO batch_held_back(batch, task, kind, files, mates) VALUES (?1,?2,?3,?4,?5)",
                    params![batch as i64, r.task as i64, r.kind, r.files, r.mates],
                )?;
            }
            Ok(())
        })
    }

    /// What [`Store::put_batch_held_back`] kept for a batch, by task.
    pub fn batch_held_back(&self, batch: u64) -> Result<Vec<HeldBackRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT task, kind, files, mates FROM batch_held_back WHERE batch = ?1 ORDER BY task",
            )?;
            let rows = st.query_map(params![batch as i64], |r| {
                Ok(HeldBackRow {
                    task: r.get::<_, i64>(0)? as u64,
                    kind: r.get(1)?,
                    files: r.get(2)?,
                    mates: r.get(3)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Forget the resume rows of batches that are finished (or gone).
    pub fn prune_batch_resume(&self) -> Result<(), StoreError> {
        self.write(|c| {
            c.execute(
                "DELETE FROM batch_resume WHERE batch NOT IN (SELECT id FROM batches WHERE finished_at IS NULL)",
                [],
            )?;
            c.execute(
                "DELETE FROM batch_ci WHERE batch NOT IN (SELECT id FROM batches WHERE finished_at IS NULL)",
                [],
            )?;
            c.execute(
                "DELETE FROM batch_held_back WHERE batch NOT IN (SELECT id FROM batches WHERE finished_at IS NULL)",
                [],
            )
            .map(|_| ())
        })
    }

    /// Abandon one unfinished batch, saying why in its note.
    pub fn abandon_batch(&self, id: u64, note: &str, now_ms: u64) -> Result<(), StoreError> {
        let n = note.to_string();
        self.write(move |c| {
            let n = c.execute(
                "UPDATE batches SET phase='abandoned', note=?2, finished_at=?3 WHERE id=?1 AND finished_at IS NULL",
                params![id as i64, n, now_ms as i64],
            )?;
            if n > 0 {
                Self::close_steps_in(c, id, Some("abandoned"), now_ms)?;
            }
            Ok(())
        })
    }

    /// A task found on the base after its batch was abandoned (a restart while the batch was
    /// promoting) landed through that batch: add it to the landed list of the newest abandoned
    /// batch of `project` that held it. Returns that batch's id, `None` if there is none or the
    /// task is already listed.
    pub fn credit_abandoned_batch(
        &self,
        project: &str,
        task: u64,
    ) -> Result<Option<u64>, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            let mut st = c.prepare(
                "SELECT id, tasks, landed, parked FROM batches
                 WHERE project=?1 AND phase='abandoned' ORDER BY id DESC LIMIT 50",
            )?;
            let rows: Vec<(i64, String, String, String)> = st
                .query_map(params![p], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<Result<_, _>>()?;
            let has = |s: &str| s.split(',').any(|x| x.trim().parse::<u64>() == Ok(task));
            for (id, tasks, landed, _parked) in rows {
                if !has(&tasks) {
                    continue;
                }
                if has(&landed) {
                    return Ok(None);
                }
                let now = if landed.is_empty() {
                    task.to_string()
                } else {
                    format!("{landed},{task}")
                };
                c.execute("UPDATE batches SET landed=?2 WHERE id=?1", params![id, now])?;
                return Ok(Some(id as u64));
            }
            Ok(None)
        })
    }

    /// Add `text` to the end of a batch's note.
    pub fn append_batch_note(&self, id: u64, text: &str) -> Result<(), StoreError> {
        let t = text.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE batches SET note = CASE WHEN note = '' THEN ?2 ELSE note || '; ' || ?2 END WHERE id = ?1",
                params![id as i64, t],
            )
            .map(|_| ())
        })
    }

    pub fn add_ref(
        &self,
        batch: u64,
        project: &str,
        kind: &str,
        name: &str,
        number: Option<u64>,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (p, k, n) = (project.to_string(), kind.to_string(), name.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO landing_refs(batch, project, kind, name, number, at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![batch as i64, p, k, n, number.map(|x| x as i64), now_ms as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    pub fn set_ref_number(&self, id: u64, number: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE landing_refs SET number = ?2 WHERE id = ?1",
                params![id as i64, number as i64],
            )
            .map(|_| ())
        })
    }

    pub fn remove_ref(&self, id: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE landing_refs SET removed = 1 WHERE id = ?1",
                params![id as i64],
            )
            .map(|_| ())
        })
    }

    /// Refs and PRs not yet cleaned up, of a project.
    pub fn open_refs(&self, project: &str) -> Result<Vec<RefRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, batch, project, kind, name, number FROM landing_refs WHERE project = ?1 AND removed = 0 ORDER BY id",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok(RefRow {
                    id: r.get::<_, i64>(0)? as u64,
                    batch: r.get::<_, i64>(1)? as u64,
                    project: r.get(2)?,
                    kind: r.get(3)?,
                    name: r.get(4)?,
                    number: r.get::<_, Option<i64>>(5)?.map(|x| x as u64),
                })
            })?;
            rows.collect()
        })
    }

    /// The issue numbers of `project` whose intake alert was already raised (kept for good).
    pub fn intake_alerted(
        &self,
        project: &str,
    ) -> Result<std::collections::BTreeSet<u64>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare("SELECT number FROM intake_alerts WHERE project = ?1")?;
            let rows = st.query_map(params![p], |r| Ok(r.get::<_, i64>(0)? as u64))?;
            rows.collect::<Result<_, _>>()
        })
    }

    /// Record that the intake alert for `number` was raised. A second call changes nothing.
    pub fn put_intake_alert(
        &self,
        project: &str,
        number: u64,
        at_ms: u64,
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO intake_alerts(project, number, alerted_at_ms) VALUES (?1,?2,?3)",
                params![p, number as i64, at_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// `(auto_runs, last_run_ms)` of issue `number`'s refines (#1749); zeros when never refined.
    pub fn intake_refine(&self, project: &str, number: u64) -> Result<(u32, u64), StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT auto_runs, last_run_ms FROM intake_refines WHERE project = ?1 AND number = ?2",
                params![p, number as i64],
                |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, i64>(1)? as u64)),
            )
            .optional()
            .map(|o| o.unwrap_or((0, 0)))
        })
    }

    /// A refine began at `at_ms`; `auto` ones are counted against the cap.
    pub fn note_intake_refine(
        &self,
        project: &str,
        number: u64,
        auto: bool,
        at_ms: u64,
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        let add = i64::from(auto);
        self.write(move |c| {
            c.execute(
                "INSERT INTO intake_refines(project, number, auto_runs, last_run_ms) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(project, number) DO UPDATE SET
                   auto_runs = auto_runs + ?3, last_run_ms = ?4",
                params![p, number as i64, add, at_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// What the owner decided about issue `number` of `project`, if anything.
    pub fn intake_decision(
        &self,
        project: &str,
        number: u64,
    ) -> Result<Option<IntakeDecisionRow>, StoreError> {
        Ok(self
            .intake_decisions(project)?
            .into_iter()
            .find(|r| r.number == number))
    }

    /// Every standing intake decision of `project`, by issue number.
    pub fn intake_decisions(&self, project: &str) -> Result<Vec<IntakeDecisionRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, number, decision, by, at_ms, reason FROM intake_decisions
                 WHERE project = ?1 ORDER BY number",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok(IntakeDecisionRow {
                    project: r.get(0)?,
                    number: r.get::<_, i64>(1)? as u64,
                    decision: r.get(2)?,
                    by: r.get(3)?,
                    at_ms: r.get::<_, i64>(4)? as u64,
                    reason: r.get(5)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Record a decision; it replaces the one before for the same issue.
    pub fn put_intake_decision(&self, row: &IntakeDecisionRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO intake_decisions(project, number, decision, by, at_ms, reason) VALUES (?1,?2,?3,?4,?5,?6)",
                params![r.project, r.number as i64, r.decision, r.by, r.at_ms as i64, r.reason],
            )
            .map(|_| ())
        })
    }

    /// Forget the decision about an issue.
    pub fn delete_intake_decision(&self, project: &str, number: u64) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM intake_decisions WHERE project = ?1 AND number = ?2",
                params![p, number as i64],
            )
            .map(|_| ())
        })
    }

    pub fn put_tracker_item(&self, row: &TrackerItemRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO tracker_items(project, number, task, title, body, priority, open, mirrored, labelled) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![r.project, r.number as i64, r.task as i64, r.title, r.body, r.priority, r.open, r.mirrored, r.labelled],
            )
            .map(|_| ())
        })
    }

    /// The dependencies the tracker last reported: issue number to blocker issue numbers.
    pub fn tracker_deps(
        &self,
        project: &str,
    ) -> Result<std::collections::BTreeMap<u64, std::collections::BTreeSet<u64>>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT number, blocker_number FROM tracker_deps WHERE project = ?1")?;
            let rows = st.query_map(params![p], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
            })?;
            let mut m: std::collections::BTreeMap<u64, std::collections::BTreeSet<u64>> =
                Default::default();
            for r in rows {
                let (n, b) = r?;
                m.entry(n).or_default().insert(b);
            }
            Ok(m)
        })
    }

    /// Replace what the tracker said an issue is blocked by.
    pub fn set_tracker_deps(
        &self,
        project: &str,
        number: u64,
        blockers: &[u64],
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        let bs = blockers.to_vec();
        self.write(move |c| {
            c.execute(
                "DELETE FROM tracker_deps WHERE project = ?1 AND number = ?2",
                params![p, number as i64],
            )?;
            for b in &bs {
                c.execute(
                    "INSERT OR IGNORE INTO tracker_deps(project, number, blocker_number) VALUES (?1,?2,?3)",
                    params![p, number as i64, *b as i64],
                )?;
            }
            Ok(())
        })
    }

    /// Owner overrides of imported tasks' blockers: `(issue number, blocker task, kind)`.
    pub fn tracker_overrides(&self, project: &str) -> Result<Vec<(u64, u64, String)>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT number, blocker_task, kind FROM tracker_overrides WHERE project = ?1 ORDER BY number, blocker_task",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, String>(2)?,
                ))
            })?;
            rows.collect()
        })
    }

    /// Record (or replace) an owner override of one blocker of an issue's task.
    pub fn put_tracker_override(
        &self,
        project: &str,
        number: u64,
        blocker_task: u64,
        kind: &str,
        at: u64,
    ) -> Result<(), StoreError> {
        let (p, k) = (project.to_string(), kind.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO tracker_overrides(project, number, blocker_task, kind, at) VALUES (?1,?2,?3,?4,?5)",
                params![p, number as i64, blocker_task as i64, k, at as i64],
            )
            .map(|_| ())
        })
    }

    /// Drop the overrides of an issue: of one kind, or of the one blocker task when given.
    pub fn drop_tracker_overrides(
        &self,
        project: &str,
        number: u64,
        kind: Option<&str>,
        blocker_task: Option<u64>,
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        let k = kind.map(String::from);
        self.write(move |c| {
            c.execute(
                "DELETE FROM tracker_overrides WHERE project = ?1 AND number = ?2
                 AND (?3 IS NULL OR kind = ?3) AND (?4 IS NULL OR blocker_task = ?4)",
                params![p, number as i64, k, blocker_task.map(|b| b as i64)],
            )
            .map(|_| ())
        })
    }

    /// What the tracker last said each issue is blocked by (every blocker it named, imported
    /// or not), and so which issues have been looked at. `None` for an issue not yet seen.
    pub fn tracker_relationship(
        &self,
        project: &str,
        number: u64,
    ) -> Result<Option<std::collections::BTreeSet<u64>>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let seen: i64 = c.query_row(
                "SELECT COUNT(*) FROM tracker_relationship_seen WHERE project = ?1 AND number = ?2",
                params![p, number as i64],
                |r| r.get(0),
            )?;
            if seen == 0 {
                return Ok(None);
            }
            let mut st = c.prepare(
                "SELECT blocker_number FROM tracker_relationship WHERE project = ?1 AND number = ?2",
            )?;
            let rows = st.query_map(params![p, number as i64], |r| Ok(r.get::<_, i64>(0)? as u64))?;
            let mut s = std::collections::BTreeSet::new();
            for r in rows {
                s.insert(r?);
            }
            Ok(Some(s))
        })
    }

    pub fn set_tracker_relationship(
        &self,
        project: &str,
        number: u64,
        blockers: &[u64],
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        let bs = blockers.to_vec();
        self.write(move |c| {
            c.execute(
                "DELETE FROM tracker_relationship WHERE project = ?1 AND number = ?2",
                params![p, number as i64],
            )?;
            for b in &bs {
                c.execute(
                    "INSERT OR IGNORE INTO tracker_relationship(project, number, blocker_number) VALUES (?1,?2,?3)",
                    params![p, number as i64, *b as i64],
                )?;
            }
            c.execute(
                "INSERT OR IGNORE INTO tracker_relationship_seen(project, number) VALUES (?1,?2)",
                params![p, number as i64],
            )?;
            Ok(())
        })
    }

    /// Record that `task` is a child of the split of issue `number` (#1750).
    pub fn add_tracker_item_task(
        &self,
        project: &str,
        number: u64,
        task: u64,
    ) -> Result<(), StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO tracker_item_tasks(project, number, task) VALUES (?1,?2,?3)",
                params![p, number as i64, task as i64],
            )
            .map(|_| ())
        })
    }

    /// The children of every split issue of `project`: issue number to task numbers.
    pub fn tracker_item_tasks(
        &self,
        project: &str,
    ) -> Result<std::collections::BTreeMap<u64, Vec<u64>>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT number, task FROM tracker_item_tasks WHERE project = ?1 ORDER BY number, task",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
            })?;
            let mut m: std::collections::BTreeMap<u64, Vec<u64>> = Default::default();
            for r in rows {
                let (n, t) = r?;
                m.entry(n).or_default().push(t);
            }
            Ok(m)
        })
    }

    pub fn tracker_items(&self, project: &str) -> Result<Vec<TrackerItemRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, number, task, title, body, priority, open, mirrored, labelled FROM tracker_items WHERE project = ?1 ORDER BY number",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok(TrackerItemRow {
                    project: r.get(0)?,
                    number: r.get::<_, i64>(1)? as u64,
                    task: r.get::<_, i64>(2)? as u64,
                    title: r.get(3)?,
                    body: r.get(4)?,
                    priority: r.get(5)?,
                    open: r.get::<_, i64>(6)? != 0,
                    mirrored: r.get(7)?,
                    labelled: r.get::<_, Option<i64>>(8)?.map(|v| v != 0),
                })
            })?;
            rows.collect()
        })
    }

    /// Record that a task's change needs approval. A hold for the same head and the same diff
    /// keeps its approval; a different diff or a different head starts over, because an
    /// approval is for one commit and one diff.
    pub fn put_hold(
        &self,
        task: u64,
        head: &str,
        diff_hash: &str,
        reasons: &str,
        now_ms: u64,
    ) -> Result<HoldRow, StoreError> {
        let (h, r, hd) = (diff_hash.to_string(), reasons.to_string(), head.to_string());
        self.write(move |c| {
            let same: bool = c
                .query_row(
                    "SELECT diff_hash = ?2 AND head = ?3 FROM self_holds WHERE task = ?1",
                    params![task as i64, h, hd],
                    |x| x.get(0),
                )
                .optional()?
                .unwrap_or(false);
            if !same {
                c.execute(
                    "INSERT OR REPLACE INTO self_holds(task, diff_hash, reasons, at, head) VALUES (?1,?2,?3,?4,?5)",
                    params![task as i64, h, r, now_ms as i64, hd],
                )?;
            }
            Ok(())
        })?;
        Ok(self.hold(task)?.expect("just written"))
    }

    /// Move a hold for exactly this diff hash to a new head, keeping its approval. Only for a
    /// hold whose hash stands for content rather than a commit (the protected hunks, #2495).
    pub fn rebind_hold_head(
        &self,
        task: u64,
        diff_hash: &str,
        head: &str,
    ) -> Result<(), StoreError> {
        let (h, hd) = (diff_hash.to_string(), head.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE self_holds SET head = ?3 WHERE task = ?1 AND diff_hash = ?2",
                params![task as i64, h, hd],
            )
            .map(|_| ())
        })
    }

    /// Turn the owner's "approve protected file changes" for a task on or off (task 1714).
    /// Keyed by task, so a restart or a retry keeps it and `clear_hold` leaves it.
    pub fn set_protected_approval(
        &self,
        task: u64,
        on: bool,
        who: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let w = who.to_string();
        self.write(move |c| {
            if on {
                c.execute(
                    "INSERT OR REPLACE INTO protected_approvals(task, by, at) VALUES (?1,?2,?3)",
                    params![task as i64, w, now_ms as i64],
                )?;
            } else {
                c.execute(
                    "DELETE FROM protected_approvals WHERE task = ?1",
                    params![task as i64],
                )?;
            }
            Ok(())
        })
    }

    /// Who approved the task's protected-file change in advance, if anyone.
    pub fn protected_approval(&self, task: u64) -> Result<Option<String>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT by FROM protected_approvals WHERE task = ?1",
                params![task as i64],
                |r| r.get(0),
            )
            .optional()
        })
    }

    /// Record the workflow files `who` approved for a task, replacing what was recorded before.
    /// `None`: nothing is approved (there was no workflow change, or the approval was turned off).
    pub fn set_workflow_approval(
        &self,
        task: u64,
        content: Option<&str>,
        who: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (w, content) = (who.to_string(), content.map(str::to_string));
        self.write(move |c| {
            match &content {
                Some(content) => c.execute(
                    "INSERT OR REPLACE INTO workflow_approvals(task, content, by, at) VALUES (?1,?2,?3,?4)",
                    params![task as i64, content, w, now_ms as i64],
                )?,
                None => c.execute(
                    "DELETE FROM workflow_approvals WHERE task = ?1",
                    params![task as i64],
                )?,
            };
            Ok(())
        })
    }

    /// The workflow files approved for a task and who approved them.
    pub fn workflow_approval(&self, task: u64) -> Result<Option<(String, String)>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT content, by FROM workflow_approvals WHERE task = ?1",
                params![task as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
    }

    /// Turn on the owner's standing approval of protected-file changes for a project (#2496).
    /// `expires_at` is a wall-clock time in ms, or `None` until the owner turns it off. A new
    /// grant replaces the one there.
    pub fn set_standing_approval(
        &self,
        project: u64,
        who: &str,
        now_ms: u64,
        expires_at: Option<u64>,
    ) -> Result<(), StoreError> {
        let w = who.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO standing_approvals(project, by, at, expires_at) VALUES (?1,?2,?3,?4)",
                params![project as i64, w, now_ms as i64, expires_at.map(|e| e as i64)],
            )?;
            Ok(())
        })
    }

    /// Remove a project's standing approval; true if there was a row.
    pub fn clear_standing_approval(&self, project: u64) -> Result<bool, StoreError> {
        self.write(move |c| {
            Ok(c.execute(
                "DELETE FROM standing_approvals WHERE project = ?1",
                params![project as i64],
            )? > 0)
        })
    }

    /// The project's standing approval as stored, expired or not.
    pub fn standing_approval_row(
        &self,
        project: u64,
    ) -> Result<Option<StandingApproval>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT project, by, at, expires_at FROM standing_approvals WHERE project = ?1",
                params![project as i64],
                standing_row,
            )
            .optional()
        })
    }

    /// The project's standing approval if it is live at `now_ms`: an expired one counts as none.
    pub fn standing_approval(
        &self,
        project: u64,
        now_ms: u64,
    ) -> Result<Option<StandingApproval>, StoreError> {
        Ok(self
            .standing_approval_row(project)?
            .filter(|s| s.live_at(now_ms)))
    }

    /// Every stored standing approval, expired or not.
    pub fn standing_approvals(&self) -> Result<Vec<StandingApproval>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, by, at, expires_at FROM standing_approvals ORDER BY project",
            )?;
            let rows = st.query_map([], standing_row)?;
            rows.collect()
        })
    }

    /// Record a testing pause (#2811); returns its id.
    #[allow(clippy::too_many_arguments)]
    pub fn start_testing_pause(
        &self,
        project: u64,
        who: &str,
        reason: &str,
        now_ms: u64,
        expires_at: u64,
        scope: &str,
        set_kind: &str,
        tasks: &[u64],
        batch_size: u64,
    ) -> Result<u64, StoreError> {
        let (w, r, s, k) = (
            who.to_string(),
            reason.to_string(),
            scope.to_string(),
            set_kind.to_string(),
        );
        let ids = tasks
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.write(move |c| {
            c.execute(
                "INSERT INTO testing_pauses(project, started_by, reason, started_at, expires_at, scope, set_kind, tasks, batch_size)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![project as i64, w, r, now_ms as i64, expires_at as i64, s, k, ids, batch_size as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// Add a task to a pause's set (once).
    pub fn testing_pause_add_task(&self, id: u64, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            let cur: String = c.query_row(
                "SELECT tasks FROM testing_pauses WHERE id = ?1",
                params![id as i64],
                |r| r.get(0),
            )?;
            if cur.split(',').any(|t| t == task.to_string()) {
                return Ok(());
            }
            let next = if cur.is_empty() {
                task.to_string()
            } else {
                format!("{cur},{task}")
            };
            c.execute(
                "UPDATE testing_pauses SET tasks = ?2 WHERE id = ?1",
                params![id as i64, next],
            )?;
            Ok(())
        })
    }

    /// End a pause that is still open; true if it was.
    pub fn end_testing_pause(&self, id: u64, now_ms: u64, how: &str) -> Result<bool, StoreError> {
        let h = how.to_string();
        self.write(move |c| {
            Ok(c.execute(
                "UPDATE testing_pauses SET ended_at = ?2, end_reason = ?3 WHERE id = ?1 AND ended_at IS NULL",
                params![id as i64, now_ms as i64, h],
            )? > 0)
        })
    }

    /// The project's open testing pause (not ended; it may have expired: see `live_at`).
    pub fn open_testing_pause(&self, project: u64) -> Result<Option<TestingPause>, StoreError> {
        self.read(move |c| {
            c.query_row(
                &format!(
                    "SELECT {TESTING_PAUSE_COLS} FROM testing_pauses WHERE project = ?1 AND ended_at IS NULL
                     ORDER BY id DESC LIMIT 1"
                ),
                params![project as i64],
                testing_pause_row,
            )
            .optional()
        })
    }

    /// The project's most recent testing pause, ended or not.
    pub fn latest_testing_pause(&self, project: u64) -> Result<Option<TestingPause>, StoreError> {
        self.read(move |c| {
            c.query_row(
                &format!(
                    "SELECT {TESTING_PAUSE_COLS} FROM testing_pauses WHERE project = ?1
                     ORDER BY id DESC LIMIT 1"
                ),
                params![project as i64],
                testing_pause_row,
            )
            .optional()
        })
    }

    /// One testing pause by id.
    pub fn testing_pause(&self, id: u64) -> Result<Option<TestingPause>, StoreError> {
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {TESTING_PAUSE_COLS} FROM testing_pauses WHERE id = ?1"),
                params![id as i64],
                testing_pause_row,
            )
            .optional()
        })
    }

    pub fn hold(&self, task: u64) -> Result<Option<HoldRow>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT task, diff_hash, reasons, at, approved_by, approved_at, head FROM self_holds WHERE task = ?1",
                params![task as i64],
                |r| {
                    Ok(HoldRow {
                        task: r.get::<_, i64>(0)? as u64,
                        diff_hash: r.get(1)?,
                        reasons: r.get(2)?,
                        at: r.get::<_, i64>(3)? as u64,
                        approved_by: r.get(4)?,
                        approved_at: r.get::<_, Option<i64>>(5)?.map(|x| x as u64),
                        head: r.get(6)?,
                    })
                },
            )
            .optional()
        })
    }

    pub fn holds(&self) -> Result<Vec<HoldRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare("SELECT task, diff_hash, reasons, at, approved_by, approved_at, head FROM self_holds ORDER BY task")?;
            let rows = st.query_map([], |r| {
                Ok(HoldRow {
                    task: r.get::<_, i64>(0)? as u64,
                    diff_hash: r.get(1)?,
                    reasons: r.get(2)?,
                    at: r.get::<_, i64>(3)? as u64,
                    approved_by: r.get(4)?,
                    approved_at: r.get::<_, Option<i64>>(5)?.map(|x| x as u64),
                    head: r.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Approve the hold, if there is an unapproved one. True if it was approved now.
    pub fn approve_hold(&self, task: u64, who: &str, now_ms: u64) -> Result<bool, StoreError> {
        let w = who.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE self_holds SET approved_by = ?2, approved_at = ?3 WHERE task = ?1 AND approved_by IS NULL",
                params![task as i64, w, now_ms as i64],
            )
            .map(|n| n > 0)
        })
    }

    // ---- held proposals (#1494) ----

    /// Keep a refused proposal as a new row (`count` 1). Returns its id.
    pub fn add_held_proposal(&self, h: &HeldProposal) -> Result<u64, StoreError> {
        let h = h.clone();
        self.write(move |c| {
            c.execute(
                "INSERT INTO held_proposals(project, source, from_task, title, body, evidence, reason, count, first_at, last_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,1,?8,?8)",
                params![h.project, h.source, h.from_task.map(|x| x as i64), h.title, h.body, h.evidence, h.reason, h.last_at as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// Count one more sighting of held proposal `id`, by the task `reporter` if one made it;
    /// returns the new count.
    pub fn bump_held_proposal(
        &self,
        id: u64,
        reason: &str,
        reporter: Option<u64>,
        now_ms: u64,
    ) -> Result<u32, StoreError> {
        let r = reason.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE held_proposals SET count = count + 1, last_at = ?2, reason = ?3 WHERE id = ?1",
                params![id as i64, now_ms as i64, r],
            )?;
            if let Some(t) = reporter {
                c.execute(
                    "UPDATE held_proposals SET reporters = reporters || ?2 || ' ' WHERE id = ?1",
                    params![id as i64, t.to_string()],
                )?;
            }
            c.query_row("SELECT count FROM held_proposals WHERE id = ?1", params![id as i64], |r| r.get::<_, i64>(0))
                .map(|n| n as u32)
        })
    }

    /// Held proposals, most often seen first.
    pub fn held_proposals(&self) -> Result<Vec<HeldProposal>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare("SELECT id, project, source, from_task, title, body, evidence, reason, count, first_at, last_at, reporters, filed_task FROM held_proposals ORDER BY count DESC, id")?;
            let rows = st.query_map([], |r| {
                Ok(HeldProposal {
                    id: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    source: r.get(2)?,
                    from_task: r.get::<_, Option<i64>>(3)?.map(|x| x as u64),
                    title: r.get(4)?,
                    body: r.get(5)?,
                    evidence: r.get(6)?,
                    reason: r.get(7)?,
                    count: r.get::<_, i64>(8)? as u32,
                    first_at: r.get::<_, i64>(9)? as u64,
                    last_at: r.get::<_, i64>(10)? as u64,
                    reporters: {
                        let first = r.get::<_, Option<i64>>(3)?.map(|x| x as u64);
                        let later: String = r.get(11)?;
                        let mut all: Vec<u64> = first.into_iter().collect();
                        for t in later.split_whitespace().filter_map(|x| x.parse().ok()) {
                            if !all.contains(&t) {
                                all.push(t);
                            }
                        }
                        all
                    },
                    filed_task: r.get::<_, Option<i64>>(12)?.map(|x| x as u64),
                })
            })?;
            rows.collect()
        })
    }

    /// Record that held proposal `id` was filed as the proposed task `task`.
    pub fn set_held_filed(&self, id: u64, task: u64, reason: &str) -> Result<(), StoreError> {
        let r = reason.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE held_proposals SET filed_task = ?2, reason = ?3 WHERE id = ?1",
                params![id as i64, task as i64, r],
            )
            .map(|_| ())
        })
    }

    /// Drop held proposal `id`; true if it existed.
    pub fn drop_held_proposal(&self, id: u64) -> Result<bool, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM held_proposals WHERE id = ?1",
                params![id as i64],
            )
            .map(|n| n > 0)
        })
    }

    // ---- proposals ----

    pub fn put_proposal(&self, p: &ProposalRow) -> Result<(), StoreError> {
        let p = p.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO proposals(task, project, source, severity, route, filed_by, title, body, evidence, key, status, reject_reason, publish_state, access, branch, pr, pr_state, at, decided_by)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    p.task as i64, p.project, p.source, p.severity, p.route,
                    p.filed_by.map(|x| x as i64), p.title, p.body, p.evidence, p.key, p.status,
                    p.reject_reason, p.publish_state, p.access, p.branch,
                    p.pr.map(|x| x as i64), p.pr_state, p.at as i64, p.decided_by
                ],
            )
            .map(|_| ())
        })
    }

    pub fn proposal(&self, task: u64) -> Result<Option<ProposalRow>, StoreError> {
        Ok(self
            .proposals_where("WHERE task = ?1", task as i64)?
            .into_iter()
            .next())
    }

    /// Every proposal, oldest first.
    pub fn proposals(&self) -> Result<Vec<ProposalRow>, StoreError> {
        self.proposals_where("WHERE ?1 = ?1", 0)
    }

    /// The proposals filed in `project`.
    pub fn proposals_in(&self, project: &str) -> Result<Vec<ProposalRow>, StoreError> {
        let all = self.proposals()?;
        Ok(all.into_iter().filter(|p| p.project == project).collect())
    }

    fn proposals_where(&self, cond: &str, arg: i64) -> Result<Vec<ProposalRow>, StoreError> {
        let sql = format!(
            "SELECT task, project, source, severity, route, filed_by, title, body, evidence, key, status, reject_reason, publish_state, access, branch, pr, pr_state, at, decided_by FROM proposals {cond} ORDER BY task"
        );
        self.read(move |c| {
            let mut st = c.prepare(&sql)?;
            let rows = st.query_map(params![arg], |r| {
                Ok(ProposalRow {
                    task: r.get::<_, i64>(0)? as u64,
                    project: r.get(1)?,
                    source: r.get(2)?,
                    severity: r.get(3)?,
                    route: r.get(4)?,
                    filed_by: r.get::<_, Option<i64>>(5)?.map(|x| x as u64),
                    title: r.get(6)?,
                    body: r.get(7)?,
                    evidence: r.get(8)?,
                    key: r.get(9)?,
                    status: r.get(10)?,
                    reject_reason: r.get(11)?,
                    publish_state: r.get(12)?,
                    access: r.get(13)?,
                    branch: r.get(14)?,
                    pr: r.get::<_, Option<i64>>(15)?.map(|x| x as u64),
                    pr_state: r.get(16)?,
                    at: r.get::<_, i64>(17)? as u64,
                    decided_by: r.get(18)?,
                })
            })?;
            rows.collect()
        })
    }

    /// How many proposals `task` has filed.
    pub fn proposals_by_task(&self, task: u64) -> Result<u32, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT COUNT(*) FROM proposals WHERE filed_by = ?1",
                params![task as i64],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u32)
        })
    }

    /// How many agent and outside proposals `project` has had since `since_ms`.
    pub fn proposals_since(&self, project: &str, since_ms: u64) -> Result<u32, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT COUNT(*) FROM proposals WHERE project = ?1 AND at >= ?2 AND source != 'owner'",
                params![p, since_ms as i64],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u32)
        })
    }

    /// Change what the owner may edit, or where a proposal stands. `f` sees the row.
    pub fn update_proposal(
        &self,
        task: u64,
        f: impl FnOnce(&mut ProposalRow),
    ) -> Result<bool, StoreError> {
        match self.proposal(task)? {
            None => Ok(false),
            Some(mut p) => {
                f(&mut p);
                self.put_proposal(&p)?;
                Ok(true)
            }
        }
    }

    pub fn clear_hold(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM self_holds WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// The task's number of `kind`, reserving one if it has none. The counter is the
    /// highest of `floor` (what the base branch already uses) and every number reserved
    /// for any task, plus one: it only goes up and a released number is never handed out
    /// again. Taken in one writer transaction, so two tasks never get the same number.
    /// `Ok(None)`: the next number would be above `ceiling`.
    pub fn reserve_number(
        &self,
        task: u64,
        kind: &str,
        floor: u32,
        ceiling: u32,
        now_ms: u64,
    ) -> Result<Option<ReservationRow>, StoreError> {
        let k = kind.to_string();
        let got = self.write(move |c| {
            let have: Option<i64> = c
                .query_row(
                    "SELECT number FROM number_reservations WHERE task = ?1 AND kind = ?2",
                    params![task as i64, k],
                    |r| r.get(0),
                )
                .optional()?;
            if have.is_some() {
                // A task that comes back (retried, restarted) keeps what it had.
                c.execute(
                    "UPDATE number_reservations SET released = 0 WHERE task = ?1 AND kind = ?2",
                    params![task as i64, k],
                )?;
                return Ok(true);
            }
            let top: i64 = c.query_row(
                "SELECT COALESCE(MAX(number), 0) FROM number_reservations WHERE kind = ?1",
                params![k],
                |r| r.get(0),
            )?;
            let n = top.max(floor as i64) + 1;
            if n > ceiling as i64 {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO number_reservations(task, kind, number, released, at) VALUES (?1,?2,?3,0,?4)",
                params![task as i64, k, n, now_ms as i64],
            )?;
            Ok(true)
        })?;
        if !got {
            return Ok(None);
        }
        Ok(self
            .reservations(task)?
            .into_iter()
            .find(|r| r.kind == kind))
    }

    /// The numbers reserved for a task.
    pub fn reservations(&self, task: u64) -> Result<Vec<ReservationRow>, StoreError> {
        Ok(self
            .all_reservations()?
            .into_iter()
            .filter(|r| r.task == task)
            .collect())
    }

    /// Every reservation, released ones included.
    pub fn all_reservations(&self) -> Result<Vec<ReservationRow>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, kind, number, released, at FROM number_reservations ORDER BY task, kind",
            )?;
            let rows = st.query_map([], |r| {
                Ok(ReservationRow {
                    task: r.get::<_, i64>(0)? as u64,
                    kind: r.get(1)?,
                    number: r.get::<_, i64>(2)? as u32,
                    released: r.get::<_, i64>(3)? != 0,
                    at: r.get::<_, i64>(4)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Keep the latest record of a running step run (and its sub-counts).
    pub fn put_progress(
        &self,
        task: u64,
        p: &mason_core::progress::Progress,
    ) -> Result<(), StoreError> {
        let p = p.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO step_progress(run, task, step, unit, done, done_src, total, \
                 total_src, message, lines, bytes, marks, last_output_ms, started_ms, updated_at, max_gap_ms, tokens) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                params![
                    p.run as i64,
                    task as i64,
                    p.step,
                    p.unit,
                    p.done.value as i64,
                    src_code(p.done.source),
                    p.total.value as i64,
                    src_code(p.total.source),
                    p.message,
                    p.output.lines as i64,
                    p.output.bytes as i64,
                    marks_text(&p.marks),
                    p.output.last_output_ms as i64,
                    p.started_ms as i64,
                    p.updated_at_ms as i64,
                    p.max_gap_ms as i64,
                    tokens_text(&p.tokens)
                ],
            )?;
            c.execute(
                "DELETE FROM step_progress_subs WHERE run = ?1",
                params![p.run as i64],
            )?;
            for s in &p.subs {
                c.execute(
                    "INSERT INTO step_progress_subs(run, name, unit, done, done_src, total, total_src) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        p.run as i64,
                        s.name,
                        s.unit,
                        s.done.value as i64,
                        src_code(s.done.source),
                        s.total.value as i64,
                        src_code(s.total.source)
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// The stored records of a task's runs (`task` of None: every task's).
    pub fn progress_rows(
        &self,
        task: Option<u64>,
    ) -> Result<Vec<(u64, mason_core::progress::Progress)>, StoreError> {
        use mason_core::progress::{Figure, Output, Progress, SubProgress};
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT task, run, step, unit, done, done_src, total, total_src, message, lines, bytes, \
                 marks, last_output_ms, started_ms, updated_at, max_gap_ms, tokens FROM step_progress ORDER BY run",
            )?;
            let mut out: Vec<(u64, Progress)> = vec![];
            let rows = st.query_map([], |r| {
                let g = |i: usize| r.get::<_, i64>(i).map(|v| v as u64);
                Ok((
                    g(0)?,
                    Progress {
                        run: g(1)?,
                        step: r.get(2)?,
                        unit: r.get(3)?,
                        done: Figure {
                            value: g(4)?,
                            source: src_of(r.get(5)?),
                        },
                        total: Figure {
                            value: g(6)?,
                            source: src_of(r.get(7)?),
                        },
                        message: r.get(8)?,
                        output: Output {
                            lines: g(9)?,
                            bytes: g(10)?,
                            last_output_ms: g(12)?,
                        },
                        marks: marks_of(&r.get::<_, String>(11)?),
                        started_ms: g(13)?,
                        updated_at_ms: g(14)?,
                        subs: vec![],
                        max_gap_ms: g(15)?,
                        tokens: tokens_of(&r.get::<_, String>(16)?),
                        ..Progress::default()
                    },
                ))
            })?;
            for row in rows {
                let (t, p) = row?;
                if task.is_none_or(|x| x == t) {
                    out.push((t, p));
                }
            }
            let mut sub = c.prepare(
                "SELECT name, unit, done, done_src, total, total_src FROM step_progress_subs \
                 WHERE run = ?1 ORDER BY name",
            )?;
            for (_, p) in out.iter_mut() {
                p.subs = sub
                    .query_map(params![p.run as i64], |r| {
                        Ok(SubProgress {
                            name: r.get(0)?,
                            unit: r.get(1)?,
                            done: Figure {
                                value: r.get::<_, i64>(2)? as u64,
                                source: src_of(r.get(3)?),
                            },
                            total: Figure {
                                value: r.get::<_, i64>(4)? as u64,
                                source: src_of(r.get(5)?),
                            },
                            // Not stored: a CI wait's breakdown is made again by the next poll.
                            jobs: None,
                        })
                    })?
                    .collect::<Result<_, _>>()?;
            }
            Ok(out)
        })
    }

    /// Drop the stored record of a run (it ended).
    pub fn drop_progress(&self, run: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM step_progress WHERE run = ?1",
                params![run as i64],
            )?;
            c.execute(
                "DELETE FROM step_progress_subs WHERE run = ?1",
                params![run as i64],
            )?;
            Ok(())
        })
    }

    /// Drop every stored record whose run is not in `open` (at daemon start).
    pub fn drop_progress_except(&self, open: Vec<u64>) -> Result<usize, StoreError> {
        self.write(move |c| {
            let runs: Vec<i64> = {
                let mut st = c.prepare("SELECT run FROM step_progress")?;
                let rows = st.query_map([], |r| r.get(0))?;
                rows.collect::<Result<_, _>>()?
            };
            let mut n = 0;
            for run in runs {
                if !open.contains(&(run as u64)) {
                    c.execute("DELETE FROM step_progress WHERE run = ?1", params![run])?;
                    c.execute(
                        "DELETE FROM step_progress_subs WHERE run = ?1",
                        params![run],
                    )?;
                    n += 1;
                }
            }
            Ok(n)
        })
    }

    /// A step run succeeded: keep its final counts, for the typical figures.
    #[allow(clippy::too_many_arguments)]
    pub fn record_history(
        &self,
        project: &str,
        task: u64,
        run: u64,
        step: &str,
        done: u64,
        lines: u64,
        gap_ms: u64,
        at_ms: u64,
    ) -> Result<(), StoreError> {
        let (project, step) = (project.to_string(), step.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO step_history(run, task, project, step, done, lines, gap_ms, at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    run as i64,
                    task as i64,
                    project,
                    step,
                    done as i64,
                    lines as i64,
                    gap_ms as i64,
                    at_ms as i64
                ],
            )?;
            Ok(())
        })
    }

    /// Append a launch row to a run; its `seq` is assigned here and returned.
    pub fn record_launch(&self, row: LaunchRow) -> Result<u64, StoreError> {
        self.write(move |c| {
            let seq: i64 = c.query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM step_launches WHERE run = ?1",
                params![row.run as i64],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT INTO step_launches(run, seq, task, step, kind, tier, level, req_model, \
                 req_effort, model, effort, provider, model_from, effort_from, retry_n, retry_max, \
                 moved_up_from, overridden, reported_model, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                params![
                    row.run as i64,
                    seq,
                    row.task as i64,
                    row.step,
                    row.kind,
                    row.tier,
                    row.level,
                    row.req_model,
                    row.req_effort,
                    row.model,
                    row.effort,
                    row.provider,
                    row.model_from,
                    row.effort_from,
                    row.retry_n as i64,
                    row.retry_max as i64,
                    row.moved_up_from,
                    row.overridden as i64,
                    row.reported_model,
                    row.at_ms as i64
                ],
            )?;
            Ok(seq as u64)
        })
    }

    /// The model the CLI reported for the run's latest session.
    pub fn set_reported_model(&self, run: u64, model: &str) -> Result<(), StoreError> {
        let model = model.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE step_launches SET reported_model = ?2 WHERE run = ?1 AND seq = \
                 (SELECT MAX(seq) FROM step_launches WHERE run = ?1)",
                params![run as i64, model],
            )?;
            Ok(())
        })
    }

    /// [`Store::set_reported_model`] for a run with more than one session at once: the newest
    /// row of `provider` that was asked for `model` and `effort`.
    pub fn set_reported_model_of(
        &self,
        run: u64,
        provider: &str,
        model: &str,
        effort: &str,
        reported: &str,
    ) -> Result<(), StoreError> {
        let provider = provider.to_string();
        let model = model.to_string();
        let effort = effort.to_string();
        let reported = reported.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE step_launches SET reported_model = ?5 WHERE run = ?1 AND seq = \
                 (SELECT MAX(seq) FROM step_launches WHERE run = ?1 AND provider = ?2 \
                 AND model = ?3 AND effort = ?4)",
                params![run as i64, provider, model, effort, reported],
            )?;
            Ok(())
        })
    }

    /// Record a lost step host (once per host id; a repeat replaces the earlier row).
    pub fn record_host_loss(&self, row: HostLossRow) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO step_host_losses(host_id, task, run, step, lost_at_ms, \
                 detail, retried) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    row.host_id,
                    row.task as i64,
                    row.run as i64,
                    row.step,
                    row.lost_at_ms as i64,
                    row.detail,
                    row.retried as i64
                ],
            )?;
            Ok(())
        })
    }

    /// Mark whether the step was re-run after this loss.
    pub fn set_host_loss_retried(&self, host_id: &str, retried: bool) -> Result<(), StoreError> {
        let host_id = host_id.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE step_host_losses SET retried = ?2 WHERE host_id = ?1",
                params![host_id, retried as i64],
            )?;
            Ok(())
        })
    }

    /// Every lost host of a task, oldest first.
    pub fn host_losses_for_task(&self, task: u64) -> Result<Vec<HostLossRow>, StoreError> {
        self.loss_query("WHERE task = ?1 ORDER BY lost_at_ms, host_id", task)
    }

    /// Every lost host at or after `since_ms`, oldest first.
    pub fn host_losses_since(&self, since_ms: u64) -> Result<Vec<HostLossRow>, StoreError> {
        self.loss_query(
            "WHERE lost_at_ms >= ?1 ORDER BY lost_at_ms, host_id",
            since_ms,
        )
    }

    fn loss_query(&self, tail: &'static str, key: u64) -> Result<Vec<HostLossRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT host_id, task, run, step, lost_at_ms, detail, retried \
                 FROM step_host_losses {tail}"
            ))?;
            let rows = st.query_map(params![key as i64], |r| {
                Ok(HostLossRow {
                    host_id: r.get(0)?,
                    task: r.get::<_, i64>(1)? as u64,
                    run: r.get::<_, i64>(2)? as u64,
                    step: r.get(3)?,
                    lost_at_ms: r.get::<_, i64>(4)? as u64,
                    detail: r.get(5)?,
                    retried: r.get::<_, i64>(6)? != 0,
                })
            })?;
            rows.collect()
        })
    }

    /// Every launch of one run, oldest first (not an internal session's, which has no run).
    pub fn launches(&self, run: u64) -> Result<Vec<LaunchRow>, StoreError> {
        self.launch_query(
            "WHERE run = ?1 AND kind <> 'internal' ORDER BY run, seq",
            run,
        )
    }

    /// Every launch of a task, oldest run first.
    pub fn launches_for_task(&self, task: u64) -> Result<Vec<LaunchRow>, StoreError> {
        self.launch_query(
            "WHERE task = ?1 AND kind <> 'internal' ORDER BY run, seq",
            task,
        )
    }

    /// Every launch row since `since_ms`, internal sessions' too (#3312), oldest first.
    pub fn launches_since(&self, since_ms: u64) -> Result<Vec<LaunchRow>, StoreError> {
        self.launch_query("WHERE at_ms >= ?1 ORDER BY at_ms, run, seq", since_ms)
    }

    /// [`Self::launches`] of each of `runs` in one read, by run then order.
    pub fn launches_of_runs(&self, runs: &[u64]) -> Result<Vec<LaunchRow>, StoreError> {
        // The ids are numbers, so they can be part of the text; `?1` is bound and unused.
        let ids = id_list(runs);
        self.launch_query(
            &format!("WHERE ?1 = 0 AND run IN ({ids}) AND kind <> 'internal' ORDER BY run, seq"),
            0,
        )
    }

    fn launch_query(&self, tail: &str, key: u64) -> Result<Vec<LaunchRow>, StoreError> {
        let tail = tail.to_string();
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT run, seq, task, step, kind, tier, level, req_model, req_effort, model, \
                 effort, provider, model_from, effort_from, retry_n, retry_max, moved_up_from, \
                 overridden, reported_model, at_ms FROM step_launches {tail}"
            ))?;
            let rows = st.query_map(params![key as i64], |r| {
                Ok(LaunchRow {
                    run: r.get::<_, i64>(0)? as u64,
                    seq: r.get::<_, i64>(1)? as u64,
                    task: r.get::<_, i64>(2)? as u64,
                    step: r.get(3)?,
                    kind: r.get(4)?,
                    tier: r.get(5)?,
                    level: r.get(6)?,
                    req_model: r.get(7)?,
                    req_effort: r.get(8)?,
                    model: r.get(9)?,
                    effort: r.get(10)?,
                    provider: r.get(11)?,
                    model_from: r.get(12)?,
                    effort_from: r.get(13)?,
                    retry_n: r.get::<_, i64>(14)? as u32,
                    retry_max: r.get::<_, i64>(15)? as u32,
                    moved_up_from: r.get(16)?,
                    overridden: r.get::<_, i64>(17)? != 0,
                    reported_model: r.get(18)?,
                    at_ms: r.get::<_, i64>(19)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// A scheduler wait for `resource` ended after `waited_ms` (task 2206).
    pub fn record_wait(
        &self,
        project: &str,
        resource: &str,
        waited_ms: u64,
        at_ms: u64,
    ) -> Result<(), StoreError> {
        let (project, resource) = (project.to_string(), resource.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO wait_history(project, resource, waited_ms, at) VALUES (?1,?2,?3,?4)",
                params![project, resource, waited_ms as i64, at_ms as i64],
            )?;
            // Task 2268: kept as a timing sample too, past the 200 kept here.
            timings::insert_sample(c, at_ms, &project, "wait", &resource, waited_ms)?;
            // Keep the newest 200 per resource: the usual wait follows recent conditions.
            c.execute(
                "DELETE FROM wait_history WHERE project = ?1 AND resource = ?2 AND id NOT IN \
                 (SELECT id FROM wait_history WHERE project = ?1 AND resource = ?2 \
                  ORDER BY id DESC LIMIT 200)",
                params![project, resource],
            )?;
            Ok(())
        })
    }

    /// The newest 200 ended waits of a project for a resource, in ms, oldest first.
    pub fn wait_history(&self, project: &str, resource: &str) -> Result<Vec<u64>, StoreError> {
        let (project, resource) = (project.to_string(), resource.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT waited_ms FROM wait_history WHERE project = ?1 AND resource = ?2 \
                 ORDER BY id",
            )?;
            let rows = st.query_map(params![project, resource], |r| {
                Ok(r.get::<_, i64>(0)? as u64)
            })?;
            rows.collect()
        })
    }

    /// The longest quiet gap of this project's successful runs of a step.
    pub fn history_gaps(&self, project: &str, step: &str) -> Result<Vec<u64>, StoreError> {
        let (project, step) = (project.to_string(), step.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT gap_ms FROM step_history WHERE project = ?1 AND step = ?2 ORDER BY run",
            )?;
            let rows = st.query_map(params![project, step], |r| Ok(r.get::<_, i64>(0)? as u64))?;
            rows.collect()
        })
    }

    /// The `(done, lines)` of this project's successful runs of a step.
    pub fn history_samples(
        &self,
        project: &str,
        step: &str,
    ) -> Result<Vec<(u64, u64)>, StoreError> {
        let (project, step) = (project.to_string(), step.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT done, lines FROM step_history WHERE project = ?1 AND step = ?2 ORDER BY run",
            )?;
            let rows = st.query_map(params![project, step], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
            })?;
            rows.collect()
        })
    }

    /// Keep the latest usage snapshot of an account (opaque JSON).
    pub fn put_usage_latest(&self, account: &str, at: u64, json: &str) -> Result<(), StoreError> {
        let (a, j) = (account.to_string(), json.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO usage_latest(account, at, snapshot) VALUES (?1,?2,?3)",
                params![a, at as i64, j],
            )?;
            Ok(())
        })
    }

    /// `(account, at, snapshot json)` for every account that has one.
    pub fn usage_latest(&self) -> Result<Vec<(String, u64, String)>, StoreError> {
        self.read(|c| {
            let mut st =
                c.prepare("SELECT account, at, snapshot FROM usage_latest ORDER BY account")?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?))
            })?;
            rows.collect()
        })
    }

    /// Keep a window reading if it is the first, 5 minutes after the last, or
    /// its state or reset differs from the last. Rows older than 8 days go.
    /// Returns whether it was kept.
    pub fn record_reading(&self, r: UsageReading) -> Result<bool, StoreError> {
        self.write(move |c| {
            let last: Option<(i64, Option<i64>, String)> = c
                .query_row(
                    "SELECT at, resets_at, state FROM usage_readings \
                     WHERE account = ?1 AND win = ?2 ORDER BY at DESC LIMIT 1",
                    params![r.account, r.window],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let keep = match last {
                None => true,
                Some((at, resets, state)) => {
                    r.at >= at as u64 + READING_GAP_SECS
                        || state != r.state
                        || resets != r.resets_at.map(|x| x as i64)
                }
            };
            if keep {
                c.execute(
                    "INSERT INTO usage_readings(account, win, at, utilization, resets_at, state) \
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![
                        r.account,
                        r.window,
                        r.at as i64,
                        r.utilization,
                        r.resets_at.map(|x| x as i64),
                        r.state
                    ],
                )?;
            }
            c.execute(
                "DELETE FROM usage_readings WHERE at < ?1",
                params![r.at.saturating_sub(READING_KEEP_SECS) as i64],
            )?;
            Ok(keep)
        })
    }

    /// Readings at or after `since`, oldest first.
    pub fn readings_since(&self, since: u64) -> Result<Vec<UsageReading>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT account, win, at, utilization, resets_at, state FROM usage_readings \
                 WHERE at >= ?1 ORDER BY at",
            )?;
            let rows = st.query_map(params![since as i64], |r| {
                Ok(UsageReading {
                    account: r.get(0)?,
                    window: r.get(1)?,
                    at: r.get::<_, i64>(2)? as u64,
                    utilization: r.get(3)?,
                    resets_at: r.get::<_, Option<i64>>(4)?.map(|x| x as u64),
                    state: r.get(5)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Hold an account (replacing any earlier hold on it).
    pub fn put_account_hold(&self, h: AccountHold) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO account_holds(account, kind, why, since_ms, until_ms, backoff_ms, probe_ms, by) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    h.account,
                    h.kind,
                    h.why,
                    h.since_ms as i64,
                    h.until_ms.map(|x| x as i64),
                    h.backoff_ms as i64,
                    h.probe_ms as i64,
                    h.by
                ],
            )?;
            Ok(())
        })
    }

    /// Every held account.
    pub fn account_holds(&self) -> Result<Vec<AccountHold>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT account, kind, why, since_ms, until_ms, backoff_ms, probe_ms, by \
                 FROM account_holds ORDER BY account",
            )?;
            let rows = st.query_map([], |r| {
                Ok(AccountHold {
                    account: r.get(0)?,
                    kind: r.get(1)?,
                    why: r.get(2)?,
                    since_ms: r.get::<_, i64>(3)? as u64,
                    until_ms: r.get::<_, Option<i64>>(4)?.map(|x| x as u64),
                    backoff_ms: r.get::<_, i64>(5)? as u64,
                    probe_ms: r.get::<_, i64>(6)? as u64,
                    by: r.get(7)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Release an account. Returns whether it was held.
    pub fn clear_account_hold(&self, account: &str) -> Result<bool, StoreError> {
        let a = account.to_string();
        self.write(move |c| {
            Ok(c.execute("DELETE FROM account_holds WHERE account = ?1", params![a])? > 0)
        })
    }

    /// Note that a window's warning was given for this reset. True the first time.
    pub fn note_warning(
        &self,
        account: &str,
        window: &str,
        resets_at: u64,
        now_ms: u64,
    ) -> Result<bool, StoreError> {
        let (a, w) = (account.to_string(), window.to_string());
        self.write(move |c| {
            Ok(c.execute(
                "INSERT OR IGNORE INTO account_warnings(account, win, resets_at, at_ms) VALUES (?1,?2,?3,?4)",
                params![a, w, resets_at as i64, now_ms as i64],
            )? > 0)
        })
    }

    /// The warnings given so far, as `(account, window, resets_at)`.
    pub fn warnings(&self) -> Result<Vec<(String, String, u64)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("SELECT account, win, resets_at FROM account_warnings")?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?;
            rows.collect()
        })
    }

    /// Store one step attempt's reported figures as a single run (part `""`): a second call
    /// for the same attempt replaces the first. See [`Store::record_usage_part`].
    pub fn record_usage_run(&self, u: UsageRun) -> Result<(), StoreError> {
        self.record_usage_part("", u)
    }

    /// Store what one CLI run (`part`, e.g. the step host's id) of a step attempt reported, and
    /// make the attempt's row in `usage_runs` the sum of all its runs (task 2182). The same run
    /// stored again (followed anew after a restart) replaces only its own figures, so it is
    /// never counted twice. A sum is `None` when no run reported that figure; the elapsed time
    /// is summed too, and the newest run gives the time, model and adapter.
    pub fn record_usage_part(&self, part: &str, u: UsageRun) -> Result<(), StoreError> {
        let part = part.to_string();
        self.write(move |c| {
            let n = |x: Option<u64>| x.map(|v| v as i64);
            c.execute(
                "INSERT OR REPLACE INTO usage_run_parts(attempt, part, task, project, step, account, \
                 model, input, output, cache_read, cache_create, cost_usd, at, adapter, duration_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                params![
                    u.attempt,
                    part,
                    u.task as i64,
                    u.project,
                    u.step,
                    u.account,
                    u.model,
                    n(u.input),
                    n(u.output),
                    n(u.cache_read),
                    n(u.cache_create),
                    u.cost_usd,
                    u.at as i64,
                    u.adapter,
                    u.duration_ms as i64
                ],
            )?;
            // SUM over only NULLs is NULL: a figure no run reported stays unreported.
            c.execute(
                "INSERT OR REPLACE INTO usage_runs(attempt, task, project, step, account, model, \
                 input, output, cache_read, cache_create, cost_usd, at, adapter, duration_ms) \
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, SUM(input), SUM(output), SUM(cache_read), \
                 SUM(cache_create), SUM(cost_usd), MAX(at), ?7, SUM(duration_ms) \
                 FROM usage_run_parts WHERE attempt = ?1",
                params![
                    u.attempt,
                    u.task as i64,
                    u.project,
                    u.step,
                    u.account,
                    u.model,
                    u.adapter
                ],
            )?;
            Ok(())
        })
    }

    /// Attempts at or after `since`, oldest first.
    pub fn usage_runs_since(&self, since: u64) -> Result<Vec<UsageRun>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT attempt, task, project, step, account, model, input, output, cache_read, \
                 cache_create, cost_usd, at, adapter, duration_ms FROM usage_runs WHERE at >= ?1 ORDER BY at, attempt",
            )?;
            let u = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<Option<u64>> {
                Ok(r.get::<_, Option<i64>>(i)?.map(|x| x as u64))
            };
            let rows = st.query_map(params![since as i64], |r| {
                Ok(UsageRun {
                    attempt: r.get(0)?,
                    task: r.get::<_, i64>(1)? as u64,
                    project: r.get(2)?,
                    step: r.get(3)?,
                    account: r.get(4)?,
                    model: r.get(5)?,
                    input: u(r, 6)?,
                    output: u(r, 7)?,
                    cache_read: u(r, 8)?,
                    cache_create: u(r, 9)?,
                    cost_usd: r.get(10)?,
                    at: r.get::<_, i64>(11)? as u64,
                    adapter: r.get(12)?,
                    duration_ms: r.get::<_, i64>(13)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Every attempt of one task, oldest first.
    pub fn usage_runs_of_task(&self, task: u64) -> Result<Vec<UsageRun>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT attempt, task, project, step, account, model, input, output, cache_read, \
                 cache_create, cost_usd, at, adapter, duration_ms FROM usage_runs WHERE task = ?1 ORDER BY at, attempt",
            )?;
            let u = |r: &rusqlite::Row, i: usize| -> rusqlite::Result<Option<u64>> {
                Ok(r.get::<_, Option<i64>>(i)?.map(|x| x as u64))
            };
            let rows = st.query_map(params![task as i64], |r| {
                Ok(UsageRun {
                    attempt: r.get(0)?,
                    task: r.get::<_, i64>(1)? as u64,
                    project: r.get(2)?,
                    step: r.get(3)?,
                    account: r.get(4)?,
                    model: r.get(5)?,
                    input: u(r, 6)?,
                    output: u(r, 7)?,
                    cache_read: u(r, 8)?,
                    cache_create: u(r, 9)?,
                    cost_usd: r.get(10)?,
                    at: r.get::<_, i64>(11)? as u64,
                    adapter: r.get(12)?,
                    duration_ms: r.get::<_, i64>(13)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Store one session's context figures. A second write for the same attempt and
    /// session (the journal read again after a restart, or the session resumed) keeps
    /// the larger peak, window and compaction count, so nothing is counted twice.
    pub fn record_context_run(&self, r: ContextRun) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "INSERT INTO context_runs(attempt, session, run, task, project, step, peak_used, \
                 final_used, window, compactions, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
                 ON CONFLICT(attempt, session) DO UPDATE SET \
                 peak_used = MAX(peak_used, excluded.peak_used), \
                 final_used = excluded.final_used, \
                 window = MAX(window, excluded.window), \
                 compactions = MAX(compactions, excluded.compactions), \
                 at_ms = excluded.at_ms",
                params![
                    r.attempt,
                    r.session,
                    r.run as i64,
                    r.task as i64,
                    r.project,
                    r.step,
                    r.peak_used as i64,
                    r.final_used as i64,
                    r.window as i64,
                    r.compactions,
                    r.at_ms as i64
                ],
            )?;
            Ok(())
        })
    }

    /// Context rows written at or after `since_ms`, oldest first.
    pub fn context_runs_since(&self, since_ms: u64) -> Result<Vec<ContextRun>, StoreError> {
        self.context_runs("at_ms >= ?1", since_ms)
    }

    /// One task's context rows, oldest first.
    pub fn context_runs_of_task(&self, task: u64) -> Result<Vec<ContextRun>, StoreError> {
        self.context_runs("task = ?1", task)
    }

    fn context_runs(&self, filter: &'static str, n: u64) -> Result<Vec<ContextRun>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT attempt, session, run, task, project, step, peak_used, final_used, \
                 window, compactions, at_ms FROM context_runs WHERE {filter} \
                 ORDER BY at_ms, attempt, session"
            ))?;
            let rows = st.query_map(params![n as i64], |r| {
                Ok(ContextRun {
                    attempt: r.get(0)?,
                    session: r.get(1)?,
                    run: r.get::<_, i64>(2)? as u64,
                    task: r.get::<_, i64>(3)? as u64,
                    project: r.get(4)?,
                    step: r.get(5)?,
                    peak_used: r.get::<_, i64>(6)? as u64,
                    final_used: r.get::<_, i64>(7)? as u64,
                    window: r.get::<_, i64>(8)? as u64,
                    compactions: r.get(9)?,
                    at_ms: r.get::<_, i64>(10)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// The task is cancelled: mark its numbers released. They stay taken.
    pub fn release_numbers(&self, task: u64) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE number_reservations SET released = 1 WHERE task = ?1 AND released = 0",
                params![task as i64],
            )
        })
    }

    /// Freeze landing because the post-land tier is red. Never replaces a freeze the CI watch holds.
    pub fn set_freeze(
        &self,
        project: &str,
        reason: &str,
        fix_task: Option<u64>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.set_freeze_from("post-land", project, reason, fix_task, now_ms)
    }

    /// Freeze landing because a gate job is red on the base branch. Replaces its own freeze
    /// (a later pass may know the fix task), never a post-land one.
    pub fn set_ci_freeze(
        &self,
        project: &str,
        reason: &str,
        fix_task: Option<u64>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.set_freeze_from("ci", project, reason, fix_task, now_ms)
    }

    /// Freeze landing because a landing base check confirmed named tests red at the base tip.
    /// A green batch of something else does not lift it (`clear_freeze` is the post-land
    /// source's); [`Store::clear_base_red_freeze`] does, when the tests pass at a moved tip.
    pub fn set_base_red_freeze(
        &self,
        project: &str,
        reason: &str,
        fix_task: Option<u64>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.set_freeze_from("base-red", project, reason, fix_task, now_ms)
    }

    /// Lift the freeze a base-confirmed red set. Other sources' freezes stay.
    pub fn clear_base_red_freeze(&self, project: &str) -> Result<bool, StoreError> {
        self.clear_freeze_from("base-red", project)
    }

    fn set_freeze_from(
        &self,
        source: &'static str,
        project: &str,
        reason: &str,
        fix_task: Option<u64>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, r) = (project.to_string(), reason.to_string());
        self.write(move |c| {
            // The same source updates its row but keeps when it began.
            c.execute(
                "INSERT INTO freezes(project, since, reason, fix_task, source) VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(project) DO UPDATE SET reason = excluded.reason, fix_task = excluded.fix_task
                 WHERE freezes.source = excluded.source",
                params![p, now_ms as i64, r, fix_task.map(|t| t as i64), source],
            )
            .map(|_| ())
        })
    }

    /// Lift the post-land freeze. A freeze the CI watch holds stays.
    pub fn clear_freeze(&self, project: &str) -> Result<bool, StoreError> {
        self.clear_freeze_from("post-land", project)
    }

    /// Lift the CI watch's freeze. A post-land freeze stays.
    pub fn clear_ci_freeze(&self, project: &str) -> Result<bool, StoreError> {
        self.clear_freeze_from("ci", project)
    }

    fn clear_freeze_from(&self, source: &'static str, project: &str) -> Result<bool, StoreError> {
        let p = project.to_string();
        self.write(move |c| {
            c.execute(
                "DELETE FROM freezes WHERE project = ?1 AND source = ?2",
                params![p, source],
            )
            .map(|n| n > 0)
        })
    }

    pub fn freezes(&self) -> Result<Vec<FreezeRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, since, reason, fix_task, source FROM freezes ORDER BY project",
            )?;
            let rows = st.query_map([], |r| {
                Ok(FreezeRow {
                    project: r.get(0)?,
                    since: r.get::<_, i64>(1)? as u64,
                    reason: r.get(2)?,
                    fix_task: r.get::<_, Option<i64>>(3)?.map(|t| t as u64),
                    source: r.get(4)?,
                })
            })?;
            rows.collect()
        })
    }

    /// What the base-branch CI watch last saw for a project (text; the daemon owns its form).
    pub fn ci_watch_state(&self, project: &str) -> Result<Option<String>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT state FROM ci_watch WHERE project = ?1",
                params![p],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn put_ci_watch_state(
        &self,
        project: &str,
        state: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s) = (project.to_string(), state.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO ci_watch(project, state, at) VALUES (?1,?2,?3)",
                params![p, s, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Record download snapshots: a row is written only when the asset is new for its project
    /// or its count differs from the latest stored row. Returns how many were written.
    pub fn record_download_snapshot(&self, rows: Vec<DownloadRow>) -> Result<usize, StoreError> {
        self.write(move |c| {
            let mut n = 0;
            for r in &rows {
                let last: Option<i64> = c
                    .query_row(
                        "SELECT count FROM release_downloads
                         WHERE project = ?1 AND repo = ?2 AND asset_id = ?3
                         ORDER BY seen_at DESC, rowid DESC LIMIT 1",
                        params![r.project, r.repo, r.asset_id as i64],
                        |x| x.get(0),
                    )
                    .optional()?;
                if last == Some(r.count as i64) {
                    continue;
                }
                c.execute(
                    "INSERT INTO release_downloads(project, repo, release_id, tag, published_at,
                        asset_id, asset_name, count, seen_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        r.project,
                        r.repo,
                        r.release_id as i64,
                        r.tag,
                        r.published_at as i64,
                        r.asset_id as i64,
                        r.asset_name,
                        r.count as i64,
                        r.seen_at as i64
                    ],
                )?;
                n += 1;
            }
            Ok(n)
        })
    }

    /// A project's snapshot rows seen at or after `since_ms`, oldest first.
    pub fn download_snapshots(
        &self,
        project: &str,
        since_ms: u64,
    ) -> Result<Vec<DownloadRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, repo, release_id, tag, published_at, asset_id, asset_name,
                        count, seen_at
                 FROM release_downloads WHERE project = ?1 AND seen_at >= ?2
                 ORDER BY seen_at, rowid",
            )?;
            let rows = st.query_map(params![p, since_ms as i64], |r| {
                Ok(DownloadRow {
                    project: r.get(0)?,
                    repo: r.get(1)?,
                    release_id: r.get::<_, i64>(2)? as u64,
                    tag: r.get(3)?,
                    published_at: r.get::<_, i64>(4)? as u64,
                    asset_id: r.get::<_, i64>(5)? as u64,
                    asset_name: r.get(6)?,
                    count: r.get::<_, i64>(7)? as u64,
                    seen_at: r.get::<_, i64>(8)? as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Note that `repo`'s releases were read at `at` ms.
    pub fn set_downloads_polled(&self, repo: &str, at: u64) -> Result<(), StoreError> {
        let r = repo.to_string();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO release_downloads_polls(repo, polled_at) VALUES (?1,?2)",
                params![r, at as i64],
            )
            .map(|_| ())
        })
    }

    /// When `repo`'s releases were last read (ms), if ever.
    pub fn downloads_polled(&self, repo: &str) -> Result<Option<u64>, StoreError> {
        let r = repo.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT polled_at FROM release_downloads_polls WHERE repo = ?1",
                params![r],
                |x| x.get::<_, i64>(0),
            )
            .optional()
            .map(|o| o.map(|v| v as u64))
        })
    }

    /// The task a crash-service issue last got, if it ever got one.
    pub fn crash_intake(
        &self,
        project: &str,
        source: &str,
        issue_id: &str,
    ) -> Result<Option<CrashIntakeRow>, StoreError> {
        let (p, s, i) = (
            project.to_string(),
            source.to_string(),
            issue_id.to_string(),
        );
        self.read(move |c| {
            c.query_row(
                "SELECT project, source, issue_id, task, marker, filed_at FROM crash_intake
                 WHERE project = ?1 AND source = ?2 AND issue_id = ?3",
                params![p, s, i],
                crash_intake_row,
            )
            .optional()
        })
    }

    pub fn put_crash_intake(&self, row: &CrashIntakeRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO crash_intake(project, source, issue_id, task, marker, filed_at)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    r.project,
                    r.source,
                    r.issue_id,
                    r.task as i64,
                    r.marker.unwrap_or_default(),
                    r.filed_at as i64
                ],
            )
            .map(|_| ())
        })
    }

    /// Every issue of a project that got a task, oldest filing first.
    pub fn crash_intake_in(&self, project: &str) -> Result<Vec<CrashIntakeRow>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT project, source, issue_id, task, marker, filed_at FROM crash_intake
                 WHERE project = ?1 ORDER BY filed_at, task",
            )?;
            let rows = st.query_map(params![p], crash_intake_row)?;
            rows.collect()
        })
    }

    /// Mark a task `now` (its own batch, ahead of the window) or `force`
    /// (no verification, past a freeze).
    pub fn set_landing_flag(
        &self,
        task: u64,
        kind: &str,
        owner: &str,
        now_ms: u64,
        head: Option<&str>,
        expires_at: Option<u64>,
    ) -> Result<(), StoreError> {
        let (k, o, h) = (kind.to_owned(), owner.to_owned(), head.map(str::to_owned));
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO landing_flags(task, kind, at, owner, head, expires_at) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    task as i64,
                    k,
                    now_ms as i64,
                    o,
                    h,
                    expires_at.map(|ms| ms as i64)
                ],
            )
            .map(|_| ())
        })
    }

    /// Mark a task `force`, bound to the `head` the owner saw and ending at `expires_at` (ms).
    pub fn set_force_flag(
        &self,
        task: u64,
        owner: &str,
        head: &str,
        now_ms: u64,
        expires_at: u64,
    ) -> Result<(), StoreError> {
        self.set_landing_flag(task, "force", owner, now_ms, Some(head), Some(expires_at))
    }

    /// The task's force mark, if it has one (whatever its age or head).
    pub fn force_mark(&self, task: u64) -> Result<Option<ForceMark>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT at, owner, head, expires_at FROM landing_flags \
                 WHERE task = ?1 AND kind = 'force'",
                params![task as i64],
                |r| {
                    Ok(ForceMark {
                        at: r.get::<_, i64>(0)? as u64,
                        owner: r.get(1)?,
                        head: r.get(2)?,
                        expires_at: r.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                    })
                },
            )
            .optional()
        })
    }

    /// Is the task forced at `head` at `now_ms`? Only a mark of kind `force` that was bound to
    /// that head and has not expired counts; a row from before the binding never does.
    pub fn force_for(&self, task: u64, head: &str, now_ms: u64) -> Result<bool, StoreError> {
        Ok(self
            .force_mark(task)?
            .is_some_and(|m| m.live_for(head, now_ms)))
    }

    /// Delete only a force mark, preserving a concurrent Land now or renewed binding.
    pub fn clear_force(&self, task: u64, stale_at: Option<(&str, u64)>) -> Result<(), StoreError> {
        let (head, now) = stale_at.unzip();
        let head = head.map(str::to_owned);
        self.write(move |c| {
            c.execute(
                "DELETE FROM landing_flags WHERE task = ?1 AND kind = 'force'
                 AND (?2 IS NULL OR head IS NOT ?2 OR expires_at IS NULL OR expires_at <= ?3)",
                params![task as i64, head, now.map(|ms| ms as i64)],
            )
            .map(|_| ())
        })
    }

    /// Every task's landing flag, by task: [`Self::landing_flag`] for all of them in one read.
    pub fn landing_flags(&self) -> Result<std::collections::HashMap<u64, String>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("SELECT task, kind FROM landing_flags")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?;
            rows.collect()
        })
    }

    pub fn landing_flag(&self, task: u64) -> Result<Option<String>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT kind FROM landing_flags WHERE task = ?1",
                params![task as i64],
                |r| r.get(0),
            )
            .optional()
        })
    }

    /// The cached trial merges of waiting tasks against `base_tip`: `(head_a, head_b, files)`.
    pub fn conflict_predictions(
        &self,
        base_tip: &str,
    ) -> Result<Vec<(String, String, Vec<String>)>, StoreError> {
        let base_tip = base_tip.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT head_a, head_b, files FROM conflict_predictions WHERE base_tip = ?1",
            )?;
            let rows = st.query_map(params![base_tip], |r| {
                let files: String = r.get(2)?;
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    files.split_terminator('\0').map(String::from).collect(),
                ))
            })?;
            rows.collect()
        })
    }

    /// Save one pass in a single transaction, including clean trials.
    pub fn put_conflict_predictions(
        &self,
        base_tip: &str,
        entries: Vec<(String, String, Vec<String>)>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let tip = base_tip.to_string();
        self.write(move |c| {
            {
                let mut insert = c.prepare(
                    "INSERT OR REPLACE INTO conflict_predictions (head_a, head_b, base_tip, files, at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for (a, b, files) in entries {
                    insert.execute(params![a, b, tip, files.join("\0"), now_ms as i64])?;
                }
            }
            Ok(())
        })
    }

    /// Forget predictions older than `before_ms`.
    pub fn prune_conflict_predictions(&self, before_ms: u64) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM conflict_predictions WHERE at < ?1",
                params![before_ms as i64],
            )
        })
    }

    /// When (ms) a task's landing flag of `kind` was set.
    pub fn landing_flag_at(&self, task: u64, kind: &str) -> Result<Option<u64>, StoreError> {
        let k = kind.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT at FROM landing_flags WHERE task = ?1 AND kind = ?2",
                params![task as i64, k],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map(|o| o.map(|v| v as u64))
        })
    }

    pub fn clear_landing_flag(&self, task: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM landing_flags WHERE task = ?1",
                params![task as i64],
            )
            .map(|_| ())
        })
    }

    /// Close an open debt, saying how it was paid.
    pub fn pay_debt(&self, id: u64, now_ms: u64, how: &str) -> Result<bool, StoreError> {
        let how = how.to_string();
        let changed = self.write(move |c| {
            c.execute(
                "UPDATE debts SET status = 'paid', paid_at = ?2, how = ?3, attempts = attempts + 1,
                 last_result = 'green' WHERE id = ?1 AND status = 'open'",
                params![id as i64, now_ms as i64, how],
            )
            .map(|n| n > 0)
        })?;
        if changed {
            self.debts_changed();
        }
        Ok(changed)
    }

    /// Close an open debt as moot: what it skipped can no longer matter (its task was canceled
    /// and never merged, or the skip had no effect). Nothing was proven, so `last_result` says
    /// `moot` and `how` says why. Listed as resolved, like a paid one. `false`: it was not open.
    pub fn moot_debt(&self, id: u64, now_ms: u64, how: &str) -> Result<bool, StoreError> {
        let how = how.to_string();
        let changed = self.write(move |c| {
            c.execute(
                "UPDATE debts SET status = 'paid', paid_at = ?2, how = ?3, last_result = 'moot'
                 WHERE id = ?1 AND status = 'open'",
                params![id as i64, now_ms as i64, how],
            )
            .map(|n| n > 0)
        })?;
        if changed {
            self.debts_changed();
        }
        Ok(changed)
    }

    /// Write an open debt off: the owner's decision, with the reason. A waived debt is
    /// resolved like a paid one and is never listed as owed. `false`: it was not open.
    pub fn waive_debt(
        &self,
        id: u64,
        now_ms: u64,
        by: &str,
        reason: &str,
    ) -> Result<bool, StoreError> {
        let (by, reason) = (by.to_string(), reason.to_string());
        let changed = self.write(move |c| {
            c.execute(
                "UPDATE debts SET status = 'waived', waived_at = ?2, waived_by = ?3, waive_reason = ?4
                 WHERE id = ?1 AND status = 'open'",
                params![id as i64, now_ms as i64, by, reason],
            )
            .map(|n| n > 0)
        })?;
        if changed {
            self.debts_changed();
        }
        Ok(changed)
    }

    /// The commit a debt's task landed. Kept once set.
    pub fn set_debt_landed(&self, id: u64, commit: &str) -> Result<(), StoreError> {
        let commit = commit.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE debts SET landed = ?2 WHERE id = ?1 AND landed = ''",
                params![id as i64, commit],
            )
            .map(|_| ())
        })
    }

    /// Replace a wrong landed commit `old` of a debt by `commit` (empty: not known). With
    /// `reopen`, a paid debt that was not closed as moot is opened again in the same write, with
    /// that text as its `last_result`. `false`: the debt no longer holds `old`.
    pub fn correct_debt_landed(
        &self,
        id: u64,
        old: &str,
        commit: &str,
        reopen: Option<&str>,
    ) -> Result<bool, StoreError> {
        let (old, commit) = (old.to_string(), commit.to_string());
        let why = reopen.map(str::to_string);
        let changed = self.write(move |c| {
            let n = c.execute(
                "UPDATE debts SET landed = ?3 WHERE id = ?1 AND landed = ?2",
                params![id as i64, old, commit],
            )?;
            if let Some(why) = why.filter(|_| n > 0) {
                c.execute(
                    "UPDATE debts SET status = 'open', paid_at = 0, how = '', last_result = ?2
                     WHERE id = ?1 AND status = 'paid' AND last_result != 'moot'",
                    params![id as i64, why],
                )?;
            }
            Ok(n > 0)
        })?;
        if changed && reopen.is_some() {
            self.debts_changed();
        }
        Ok(changed)
    }

    /// A run tried an open debt and its suite was red.
    pub fn debt_tried(&self, id: u64, now_ms: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE debts SET tried_at = ?2, attempts = attempts + 1, last_result = 'red' WHERE id = ?1",
                params![id as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// A run tried an open debt and its suite was red on `tests` (sorted here). Counts the runs in
    /// a row that failed on exactly those tests; a red that named none, or other tests, starts
    /// the count again. Returns the count.
    pub fn debt_red_run(&self, id: u64, now_ms: u64, tests: &[String]) -> Result<u64, StoreError> {
        let joined = red_run_names(tests).join("\n");
        self.write(move |c| {
            let (prev, streak): (String, i64) = c.query_row(
                "SELECT red_tests, red_streak FROM debts WHERE id = ?1",
                params![id as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let next = if !joined.is_empty() && prev == joined {
                streak + 1
            } else if joined.is_empty() {
                0
            } else {
                1
            };
            c.execute(
                "UPDATE debts SET tried_at = ?2, attempts = attempts + 1, last_result = 'red',
                 red_tests = ?3, red_streak = ?4 WHERE id = ?1",
                params![id as i64, now_ms as i64, joined, next],
            )?;
            Ok(next as u64)
        })
    }

    /// The idle pass gave up on an open debt: it raised the stuck notice at `now_ms`.
    pub fn set_debt_stuck(&self, id: u64, now_ms: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE debts SET stuck_at = ?2 WHERE id = ?1 AND stuck_at = 0",
                params![id as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The green runs of landing batches of `project` whose task key names `task`: `(tasks,
    /// filter, detail, at_ms)`, newest first.
    pub fn green_batch_runs_with(
        &self,
        project: &str,
        task: u64,
    ) -> Result<Vec<(String, String, String, u64)>, StoreError> {
        let p = project.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT tasks, filter, detail, at_ms FROM batch_runs WHERE project = ?1 AND green = 1
                 ORDER BY at_ms DESC",
            )?;
            let rows = st.query_map(params![p], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64))
            })?;
            let mut out = vec![];
            for row in rows {
                let row: (String, String, String, u64) = row?;
                let has = row.0.split(',').any(|e| {
                    e.split('@').next().and_then(|i| i.parse::<u64>().ok()) == Some(task)
                });
                if has {
                    out.push(row);
                }
            }
            Ok(out)
        })
    }

    /// A run of the suite on the base branch's tip was red: where, which tests, when. Replaces
    /// the suite's earlier record.
    pub fn put_suite_red(
        &self,
        project: &str,
        suite: &str,
        base: &str,
        tests: &[String],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (p, s, b) = (project.to_string(), suite.to_string(), base.to_string());
        let tests = tests.join("\n");
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO suite_red(project, suite, base, tests, at_ms) VALUES (?1,?2,?3,?4,?5)",
                params![p, s, b, tests, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// The suite's last red run on the base branch: (base, failing tests, when), if it has not
    /// since been cleared by a green.
    pub fn suite_red(
        &self,
        project: &str,
        suite: &str,
    ) -> Result<Option<(String, Vec<String>, u64)>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT base, tests, at_ms FROM suite_red WHERE project = ?1 AND suite = ?2",
                params![p, s],
                |r| {
                    let tests: String = r.get(1)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        tests.lines().map(str::to_string).collect(),
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()
        })
    }

    /// A green run ends the suite's red record.
    pub fn clear_suite_red(&self, project: &str, suite: &str) -> Result<(), StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM suite_red WHERE project = ?1 AND suite = ?2",
                params![p, s],
            )
            .map(|_| ())
        })
    }

    /// Every `(base, at_ms, executed)` a suite was recorded green at, in any project.
    pub fn suite_green_all(&self, suite: &str) -> Result<Vec<(String, u64, usize)>, StoreError> {
        let s = suite.to_string();
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT base, at_ms, executed FROM suite_green WHERE suite = ?1")?;
            let rows = st.query_map(params![s], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as usize,
                ))
            })?;
            rows.collect()
        })
    }

    /// Every base a suite was recorded green at, newest first.
    pub fn suite_green_bases(
        &self,
        project: &str,
        suite: &str,
    ) -> Result<Vec<(String, u64)>, StoreError> {
        let (p, s) = (project.to_string(), suite.to_string());
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT base, at_ms FROM suite_green WHERE project = ?1 AND suite = ?2
                 ORDER BY at_ms DESC",
            )?;
            let rows = st.query_map(params![p, s], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })?;
            rows.collect()
        })
    }

    pub fn put_quarantine(
        &self,
        suite: &str,
        test: &str,
        owner: &str,
        expires_at_ms: u64,
        reason: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t, o, r) = (
            suite.to_string(),
            test.to_string(),
            owner.to_string(),
            reason.to_string(),
        );
        let written = self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO quarantine(suite, test, owner, expires_at, reason, at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![s, t, o, expires_at_ms as i64, r, now_ms as i64],
            )
            .map(|_| ())
        });
        self.shared.ledger_epoch.fetch_add(1, Ordering::SeqCst);
        written
    }

    #[allow(clippy::too_many_arguments)]
    /// An automatic quarantine of a repeat flake (s253): ledger source `flaky`, which the known-red
    /// bypass honours like an owner's quarantine but the ledger's own rules (a run that proves the
    /// test green, a fix task, the stale-entry alert) never touch. It lasts until `expires_at_ms`.
    pub fn put_flaky_quarantine(
        &self,
        suite: &str,
        test: &str,
        owner: &str,
        expires_at_ms: u64,
        reason: &str,
        note: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t, o, r, n) = (
            suite.to_string(),
            test.to_string(),
            owner.to_string(),
            reason.to_string(),
            note.to_string(),
        );
        let written = self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO quarantine(suite, test, owner, expires_at, reason, at, source, note, last_seen_ms, cause) \
                 VALUES (?1,?2,?3,?4,?5,?6,'flaky',?7,?6, COALESCE((SELECT cause FROM quarantine \
                 WHERE suite = ?1 AND test = ?2 AND expires_at > ?6), ''))",
                params![s, t, o, expires_at_ms as i64, r, now_ms as i64, n],
            )
            .map(|_| ())
        });
        self.shared.ledger_epoch.fetch_add(1, Ordering::SeqCst);
        written
    }

    /// Why the quarantined `test` flaked, as its fix named it (decision 4575); empty when not
    /// recorded, `None` without an entry. It goes when the quarantine is lifted.
    pub fn quarantine_cause(&self, suite: &str, test: &str) -> Result<Option<String>, StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT cause FROM quarantine WHERE suite = ?1 AND test = ?2",
                params![s, t],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn set_quarantine_cause(
        &self,
        suite: &str,
        test: &str,
        cause: &str,
    ) -> Result<(), StoreError> {
        let (s, t, x) = (suite.to_string(), test.to_string(), cause.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET cause = ?3 WHERE suite = ?1 AND test = ?2",
                params![s, t, x],
            )
            .map(|_| ())
        })
    }

    pub fn remove_quarantine(&self, suite: &str, test: &str) -> Result<usize, StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.write(move |c| {
            c.execute(
                "DELETE FROM quarantine WHERE suite = ?1 AND test = ?2",
                params![s, t],
            )
        })
    }

    /// `(suite, test, owner, expires_at_ms, reason)` still in force at `now_ms`.
    #[allow(clippy::type_complexity)]
    pub fn quarantined(
        &self,
        now_ms: u64,
    ) -> Result<Vec<(String, String, String, u64, String)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, owner, expires_at, reason FROM quarantine WHERE expires_at > ?1 AND source IN ('owner', 'flaky') ORDER BY suite, test",
            )?;
            let rows = st.query_map(params![now_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64, r.get(4)?))
            })?;
            rows.collect()
        })
    }

    /// Grows with every write that adds or renews a known-red entry. A reader that kept the
    /// value from before it read the ledger knows when to read again.
    pub fn ledger_epoch(&self) -> u64 {
        self.shared.ledger_epoch.load(Ordering::SeqCst)
    }

    /// Note that `test` was seen red at `base`, with no error recorded and the default expiry.
    pub fn ledger_seen_red(
        &self,
        suite: &str,
        test: &str,
        source: &str,
        base: &str,
        now_ms: u64,
    ) -> Result<bool, StoreError> {
        self.ledger_seen_red_with(
            suite,
            test,
            source,
            base,
            now_ms,
            "",
            "",
            now_ms.saturating_add(KNOWN_RED_TTL_MS),
        )
    }

    /// Note that `test` was seen red at `base` with `first_error` (normalised) in `project`.
    /// Adds a ledger entry expiring at `expires_at` if there is none and returns `true`;
    /// otherwise only refreshes `last_seen_ms` (the expiry is never pushed out) and fills in an
    /// error and project the entry lacks. An owner or flaky quarantine that has expired excuses
    /// nothing, so it counts as absent and the new entry replaces it (decision 3718).
    #[allow(clippy::too_many_arguments)]
    pub fn ledger_seen_red_with(
        &self,
        suite: &str,
        test: &str,
        source: &str,
        base: &str,
        now_ms: u64,
        first_error: &str,
        project: &str,
        expires_at: u64,
    ) -> Result<bool, StoreError> {
        let (s, t, src, b, e, p) = (
            suite.to_string(),
            test.to_string(),
            source.to_string(),
            base.to_string(),
            first_error.to_string(),
            project.to_string(),
        );
        let written = self.write(move |c| {
            c.execute(
                "DELETE FROM quarantine WHERE suite = ?1 AND test = ?2 AND source <> 'base' AND expires_at <= ?3",
                params![s, t, now_ms as i64],
            )?;
            let n = c.execute(
                "UPDATE quarantine SET last_seen_ms = ?3, \
                 first_error = CASE WHEN first_error IN ('', ?6) THEN ?4 ELSE first_error END, \
                 project = CASE WHEN project = '' THEN ?5 ELSE project END \
                 WHERE suite = ?1 AND test = ?2",
                params![s, t, now_ms as i64, e, p, NO_MESSAGE],
            )?;
            if n > 0 {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO quarantine(suite, test, owner, expires_at, reason, at, source, first_base, last_seen_ms, first_error, project) \
                 VALUES (?1,?2,'mason',?6,'red at the merge base',?3,?4,?5,?3,?7,?8)",
                params![s, t, now_ms as i64, src, b, expires_at.min(i64::MAX as u64) as i64, e, p],
            )
            .map(|_| true)
        });
        self.shared.ledger_epoch.fetch_add(1, Ordering::SeqCst);
        written
    }

    /// Store `first_error`, as a run at the base gave it, in the base-red entry of `test` if it
    /// records none. Never adds an entry.
    pub fn ledger_fill_error(
        &self,
        suite: &str,
        test: &str,
        first_error: &str,
    ) -> Result<(), StoreError> {
        let (s, t, e) = (suite.to_string(), test.to_string(), first_error.to_string());
        if e.is_empty() {
            return Ok(());
        }
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET first_error = ?3 \
                 WHERE suite = ?1 AND test = ?2 AND source = 'base' AND first_error IN ('', ?4)",
                params![s, t, e, NO_MESSAGE],
            )
            .map(|_| ())
        })
    }

    /// The unexpired base-red entries for `suite`: `(test, first_error)`. What may excuse a red.
    pub fn ledger_base_reds(
        &self,
        suite: &str,
        now_ms: u64,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let s = suite.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT test, first_error FROM quarantine WHERE suite = ?1 AND source = 'base' AND expires_at > ?2 ORDER BY test",
            )?;
            let rows = st.query_map(params![s, now_ms as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
    }

    /// Lift landing's known-red ceiling freeze. Another source's freeze stays.
    pub fn clear_known_red_freeze(&self, project: &str) -> Result<bool, StoreError> {
        self.clear_freeze_from("known-red-ceiling", project)
    }

    /// Freeze landing because the unexpired known-red entries exceed the ceiling. Never replaces
    /// another source's freeze.
    pub fn set_known_red_freeze(
        &self,
        project: &str,
        reason: &str,
        fix_task: Option<u64>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.set_freeze_from("known-red-ceiling", project, reason, fix_task, now_ms)
    }

    /// Make MASON's `mason:exhausted` entries its own ledger entries (source `exhausted`), not an
    /// owner's quarantine, and take the fix task from a `task #N` reason. Entries are written in
    /// the old shape by `knownred::add` and by daemons before this. Returns how many changed.
    pub fn ledger_adopt_exhausted(&self) -> Result<usize, StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET source = 'exhausted', \
                 fix_task = CASE WHEN reason GLOB 'task #[0-9]*' THEN CAST(substr(reason, 7) AS INTEGER) ELSE fix_task END \
                 WHERE source = 'owner' AND owner = 'mason:exhausted'",
                [],
            )
        })
    }

    /// Set who an entry MASON added is from (never an owner's quarantine).
    pub fn ledger_set_owner(&self, suite: &str, test: &str, owner: &str) -> Result<(), StoreError> {
        let (s, t, o) = (suite.to_string(), test.to_string(), owner.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET owner = ?3 WHERE suite = ?1 AND test = ?2 AND source NOT IN ('owner', 'flaky')",
                params![s, t, o],
            )
            .map(|_| ())
        })
    }

    /// Set the fix task of a ledger entry (and clear the note).
    pub fn ledger_set_fix(&self, suite: &str, test: &str, fix: u64) -> Result<(), StoreError> {
        let (s, t) = (suite.to_string(), test.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET fix_task = ?3 WHERE suite = ?1 AND test = ?2 AND source NOT IN ('owner', 'flaky')",
                params![s, t, fix as i64],
            )
            .map(|_| ())
        })
    }

    /// Reopen an entry whose fix landed but whose test is still red.
    pub fn ledger_reopen(
        &self,
        suite: &str,
        test: &str,
        note: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (s, t, n) = (suite.to_string(), test.to_string(), note.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE quarantine SET note = ?3, last_seen_ms = ?4 WHERE suite = ?1 AND test = ?2 AND source NOT IN ('owner', 'flaky')",
                params![s, t, n, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Lift ledger entries (never an owner's quarantine) for tests a run executed and passed.
    /// Returns the tests lifted.
    pub fn ledger_lift(&self, suite: &str, passed: &[String]) -> Result<Vec<String>, StoreError> {
        let s = suite.to_string();
        let passed = passed.to_vec();
        self.write(move |c| {
            let mut lifted = vec![];
            for t in passed {
                let n = c.execute(
                    "DELETE FROM quarantine WHERE suite = ?1 AND test = ?2 AND source NOT IN ('owner', 'flaky')",
                    params![s, t],
                )?;
                if n > 0 {
                    lifted.push(t);
                }
            }
            Ok(lifted)
        })
    }

    /// Every entry of the ledger (owner quarantines too, expired or not).
    pub fn ledger(&self) -> Result<Vec<LedgerRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT suite, test, owner, expires_at, reason, source, fix_task, first_base, last_seen_ms, at, note, first_error, project \
                 FROM quarantine ORDER BY suite, test",
            )?;
            let rows = st.query_map([], |r| {
                Ok(LedgerRow {
                    suite: r.get(0)?,
                    test: r.get(1)?,
                    owner: r.get(2)?,
                    expires_at: r.get::<_, i64>(3)? as u64,
                    reason: r.get(4)?,
                    source: r.get(5)?,
                    fix_task: r.get::<_, Option<i64>>(6)?.map(|n| n as u64),
                    first_base: r.get(7)?,
                    last_seen_ms: r.get::<_, i64>(8)? as u64,
                    at: r.get::<_, i64>(9)? as u64,
                    note: r.get(10)?,
                    first_error: r.get(11)?,
                    project: r.get(12)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn set_closing(
        &self,
        task: u64,
        verdict: &str,
        note: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (v, n) = (verdict.to_string(), note.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO closings(task, verdict, note, at) VALUES (?1,?2,?3,?4)",
                params![task as i64, v, n, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// `(verdict, note)`.
    pub fn closing(&self, task: u64) -> Result<Option<(String, String)>, StoreError> {
        self.read(move |c| {
            c.query_row(
                "SELECT verdict, note FROM closings WHERE task = ?1",
                params![task as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
    }

    /// File a bug: the reconcile sweep found something the event path missed.
    pub fn record_bug(&self, at_ms: u64, kind: &str, detail: &str) -> Result<(), StoreError> {
        let (rtx, rrx) = channel();
        self.tx
            .send(Cmd::Bug(at_ms, kind.into(), detail.into(), rtx))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Bugs filed so far: `(at_ms, kind, detail)`, oldest first.
    pub fn bugs(&self) -> Result<Vec<(u64, String, String)>, StoreError> {
        let conn = self.reader.get("bugs");
        let mut st = conn.prepare("SELECT at, kind, detail FROM bugs ORDER BY id")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Bugs filed at or after `since_ms`: `(at_ms, kind, detail)`, oldest first.
    pub fn bugs_since(&self, since_ms: u64) -> Result<Vec<(u64, String, String)>, StoreError> {
        let conn = self.reader.get("bugs_since");
        let mut st =
            conn.prepare("SELECT at, kind, detail FROM bugs WHERE at >= ?1 ORDER BY id")?;
        let rows = st.query_map(params![since_ms as i64], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// The projection tables as sorted text lines, for tests and diagnostics.
    pub fn projection_dump(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.reader.get("projection_dump");
        dump_db(&conn)
    }

    /// Check that the log is contiguous and replays cleanly, and that the
    /// projections match that replay exactly (nothing half-applied).
    /// A consistent copy of the whole database in a new file (`VACUUM INTO`):
    /// the backup taken before a new build takes over, and the copy a new
    /// build proves its migrations on.
    pub fn backup_to(&self, dest: &Path) -> Result<(), StoreError> {
        let d = dest.display().to_string();
        let _ = std::fs::remove_file(dest);
        // Its own read-only connection: the copy can take seconds, and must not hold the
        // shared reader's mutex while every other read in the daemon waits.
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.execute("VACUUM INTO ?1", params![d])?;
        Ok(())
    }

    /// `PRAGMA quick_check` on the live database, on a connection of its own. Empty when the
    /// database is sound; otherwise the first lines of what it reported.
    pub fn quick_check(&self) -> Result<Vec<String>, StoreError> {
        quick_check_file(&self.path)
    }

    pub fn verify(&self) -> Result<(), StoreError> {
        // Its own connection: the replay can take seconds, and must not hold the shared
        // reader's mutex while every other read in the daemon waits.
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        // One read snapshot for every query below. Without it, an event appended between
        // the count and the last sequence number reads as a gap in a healthy log, and the
        // replay and the projection dump could be taken at different points.
        let _snapshot = conn.unchecked_transaction()?;
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?;
        let last = last_seq(&conn)?;
        if n as u64 != last {
            return Err(StoreError::Inconsistent(format!(
                "{n} events but last seq {last}: gap"
            )));
        }
        let projected = projected_seq(&conn)?;
        if projected != last {
            return Err(StoreError::Inconsistent(format!(
                "projected {projected}, log at {last}"
            )));
        }
        let world = replay(&conn)?;
        // Every snapshot this build wrote must decode and, with the events after it, give
        // exactly the world the full replay gave. (Open ignores a bad snapshot; the proof
        // that none is bad is here.)
        let mut st = conn.prepare(
            "SELECT seq, body FROM world_snapshots WHERE reducer_hash = ?1 AND seq <= ?2 ORDER BY seq",
        )?;
        let rows = st
            .query_map(params![snapshot::reducer_hash(), last as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (seq, body) in rows {
            let snap = snapshot::decode(&body).map_err(|_| {
                StoreError::Inconsistent(format!("the world snapshot at {seq} does not decode"))
            })?;
            let (tail, _) = replay_from(&conn, snap, seq as u64).map_err(|e| {
                StoreError::Inconsistent(format!(
                    "the events after the world snapshot at {seq} do not reduce: {e:?}"
                ))
            })?;
            if tail != world {
                return Err(StoreError::Inconsistent(format!(
                    "the world snapshot at {seq} plus the events after it differs from a full replay"
                )));
            }
        }
        let (want, got) = (dump_world(&world), dump_db(&conn)?);
        if want != got {
            let full = self.path.with_extension("verify-dump.txt");
            let _ = std::fs::write(
                &full,
                format!("want:\n{}\n\ngot:\n{}\n", want.join("\n"), got.join("\n")),
            );
            return Err(StoreError::Inconsistent(format!(
                "projection differs from replay:\n{}\n(both full dumps: {})",
                dump_diff(&want, &got, 5),
                full.display()
            )));
        }
        Ok(())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(h) = self.writer.take() {
            let _ = h.join();
        }
    }
}

fn src_code(s: mason_core::progress::Source) -> i64 {
    use mason_core::progress::Source::*;
    match s {
        None => 0,
        Reported => 1,
        Counted => 2,
        History => 3,
        Expected => 4,
        Minimum => 5,
    }
}

fn src_of(n: i64) -> mason_core::progress::Source {
    use mason_core::progress::Source::*;
    match n {
        1 => Reported,
        2 => Counted,
        3 => History,
        4 => Expected,
        5 => Minimum,
        _ => None,
    }
}

/// The most values one `IN (...)` list holds; a statement with a few of them stays far under
/// SQLite's limit of variables.
const IN_LIST_MAX: usize = 500;

/// `values`, each once.
fn distinct(values: &[String]) -> Vec<String> {
    let set: std::collections::BTreeSet<&String> = values.iter().collect();
    set.into_iter().cloned().collect()
}

/// The greens of one key `[project, def_hash, tree, host_kind]` (#3976): the key and each name
/// are stored once; a green already there stays as it is. `last_ms` of the key moves only with a
/// new green, and then always: past the one before, also for a green of the same or an earlier
/// time, so [`Store::green_marker`] sees every one.
fn put_greens(
    c: &Connection,
    key: [&String; 4],
    names: &[String],
    task: u64,
    now_ms: u64,
) -> rusqlite::Result<()> {
    let [p, d, t, h] = key;
    let at = now_ms as i64;
    c.execute(
        "INSERT INTO test_green_keys(project, def_hash, tree, host_kind, last_ms) \
         VALUES (?1,?2,?3,?4,?5) ON CONFLICT(project, def_hash, tree, host_kind) DO NOTHING",
        params![p, d, t, h, at],
    )?;
    let key_id: i64 = c.query_row(
        "SELECT id FROM test_green_keys \
         WHERE project = ?1 AND def_hash = ?2 AND tree = ?3 AND host_kind = ?4",
        params![p, d, t, h],
        |r| r.get(0),
    )?;
    let mut new_name = c.prepare(
        "INSERT INTO test_green_names(name, last_ms) VALUES (?1,?2) ON CONFLICT(name) DO NOTHING",
    )?;
    let mut name_id = c.prepare("SELECT id FROM test_green_names WHERE name = ?1")?;
    let mut green = c.prepare(
        "INSERT INTO test_greens(key_id, name_id, task, at_ms) VALUES (?1,?2,?3,?4) \
         ON CONFLICT(key_id, name_id) DO NOTHING",
    )?;
    let mut touch =
        c.prepare("UPDATE test_green_names SET last_ms = ?2 WHERE id = ?1 AND last_ms < ?2")?;
    let mut added = false;
    for name in names {
        new_name.execute(params![name, at])?;
        let id: i64 = name_id.query_row(params![name], |r| r.get(0))?;
        if green.execute(params![key_id, id, task as i64, at])? > 0 {
            touch.execute(params![id, at])?;
            added = true;
        }
    }
    if added {
        c.execute(
            "UPDATE test_green_keys SET last_ms = MAX(last_ms + 1, ?2) WHERE id = ?1",
            params![key_id, at],
        )?;
    }
    Ok(())
}

fn marks_text(m: &std::collections::BTreeMap<String, u64>) -> String {
    m.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn tokens_text(m: &std::collections::BTreeMap<String, mason_core::progress::Tokens>) -> String {
    let f = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_default();
    m.iter()
        .map(|(k, t)| {
            format!(
                "{k}={},{},{},{},{}",
                f(t.input),
                f(t.output),
                f(t.cache_read),
                f(t.cache_write),
                f(t.cost_nano_usd)
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn tokens_of(t: &str) -> std::collections::BTreeMap<String, mason_core::progress::Tokens> {
    t.split(';')
        .filter_map(|p| {
            let (k, v) = p.rsplit_once('=')?;
            let f: Vec<Option<u64>> = v.split(',').map(|x| x.parse().ok()).collect();
            if f.len() != 5 {
                return None;
            }
            Some((
                k.to_string(),
                mason_core::progress::Tokens {
                    input: f[0],
                    output: f[1],
                    cache_read: f[2],
                    cache_write: f[3],
                    cost_nano_usd: f[4],
                },
            ))
        })
        .collect()
}

fn marks_of(t: &str) -> std::collections::BTreeMap<String, u64> {
    t.split(';')
        .filter_map(|p| {
            let (k, v) = p.rsplit_once('=')?;
            Some((k.to_string(), v.parse().ok()?))
        })
        .collect()
}

/// One post-landing re-run of a suite's known-red tests (task 1380).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerRun {
    pub project: String,
    pub task: u64,
    /// The name it ran under, `<suite>~ledger`.
    pub suite: String,
    /// Its wall time, waits for the machine included.
    pub ms: u64,
    /// `MASON_TEST_MIN_WAIT_S` as it ran.
    pub floor_s: u64,
    pub at_ms: u64,
}

/// How many runs of a test its time is kept for (s634).
pub const TEST_TIME_RUNS: usize = 10;

/// How long a recorded test green or red is kept (#2871): 14 days.
pub const TEST_GREEN_KEEP_MS: u64 = 14 * 24 * 3600 * 1000;

/// `(project, suite, test, host)`: what [`rank_slowest`] groups times by.
pub type SlowKey = (String, String, String, String);

/// One test's stored group (test groups). `group` empty and `mean_ms` `None`: the test ran and
/// recorded no time.
#[derive(Clone, Debug, PartialEq)]
pub struct TestGroupRow {
    pub suite: String,
    pub test: String,
    pub group: String,
    pub mean_ms: Option<f64>,
    /// When it entered this group.
    pub since_ms: u64,
    /// When a time (or an untimed run) of it was last recorded.
    pub seen_ms: u64,
}

/// One entry of [`Store::slowest_tests`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlowTest {
    pub project: String,
    pub suite: String,
    pub test: String,
    /// Where the time was measured: `github`, a node's id, `local`, or `""` (recorded before
    /// hosts were kept).
    pub host: String,
    pub median_ms: u64,
    pub runs: usize,
    pub suite_total_ms: u64,
}

/// The median of the newest `TEST_TIME_RUNS` of `times` (newest first).
pub fn test_median(times: &[u64]) -> u64 {
    let mut v: Vec<u64> = times.iter().copied().take(TEST_TIME_RUNS).collect();
    v.sort_unstable();
    match v.len() {
        0 => 0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2,
    }
}

/// Rank tests (each with its times, newest first) by median, longest first, ties by name.
pub fn rank_slowest(
    by: std::collections::BTreeMap<SlowKey, Vec<u64>>,
    limit: usize,
) -> Vec<SlowTest> {
    // A suite's total counts each test once, at its slowest host.
    let mut longest: std::collections::BTreeMap<(String, String, String), u64> = Default::default();
    let mut all: Vec<SlowTest> = by
        .into_iter()
        .map(|((project, suite, test, host), t)| {
            let median_ms = test_median(&t);
            let e = longest
                .entry((project.clone(), suite.clone(), test.clone()))
                .or_default();
            *e = (*e).max(median_ms);
            SlowTest {
                project,
                suite,
                test,
                host,
                median_ms,
                runs: t.len().min(TEST_TIME_RUNS),
                suite_total_ms: 0,
            }
        })
        .collect();
    let mut totals: std::collections::BTreeMap<(String, String), u64> = Default::default();
    for ((project, suite, _), ms) in longest {
        *totals.entry((project, suite)).or_default() += ms;
    }
    for t in &mut all {
        t.suite_total_ms = totals[&(t.project.clone(), t.suite.clone())];
    }
    all.sort_by_key(|b| std::cmp::Reverse(b.median_ms));
    all.truncate(limit);
    all
}

fn batch_red_test_details(c: &Connection, batch: u64) -> rusqlite::Result<Vec<String>> {
    let mut st =
        c.prepare("SELECT detail FROM batch_red_tests WHERE batch = ?1 ORDER BY suite, name")?;
    let rows = st.query_map([batch as i64], |r| r.get(0))?;
    rows.collect()
}

/// The key of a batch's tasks in `batch_runs`: `id@head`, sorted by id, comma separated.
pub fn batch_run_key(tasks: &[(u64, String)]) -> String {
    let mut v: Vec<&(u64, String)> = tasks.iter().collect();
    v.sort();
    v.iter()
        .map(|(i, h)| format!("{i}@{h}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The key of a set of tests: sorted, one per line.
fn probe_key(tests: &[String]) -> String {
    let mut v = tests.to_vec();
    v.sort();
    v.dedup();
    v.join("\n")
}

/// The columns of a `debts` row, in the order [`debt_row`] reads them.
const DEBT_COLS: &str =
    "id, at, task, project, scope, reason, owner, deferred, status, how, landed, tried_at,
                 attempts, last_result, waived_at, waived_by, waive_reason, COALESCE(paid_at, 0),
                 red_tests, red_streak, stuck_at, owed, head";

fn debt_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DebtRow> {
    Ok(DebtRow {
        id: r.get::<_, i64>(0)? as u64,
        at: r.get::<_, i64>(1)? as u64,
        task: r.get::<_, i64>(2)? as u64,
        project: r.get(3)?,
        scope: r.get(4)?,
        reason: r.get(5)?,
        owner: r.get(6)?,
        deferred: r.get::<_, i64>(7)? != 0,
        status: r.get(8)?,
        how: r.get(9)?,
        landed: r.get(10)?,
        tried_at: r.get::<_, i64>(11)? as u64,
        attempts: r.get::<_, i64>(12)? as u64,
        last_result: r.get(13)?,
        waived_at: r.get::<_, i64>(14)? as u64,
        waived_by: r.get(15)?,
        waive_reason: r.get(16)?,
        paid_at: r.get::<_, i64>(17)? as u64,
        red_tests: r.get(18)?,
        red_streak: r.get::<_, i64>(19)? as u64,
        stuck_at: r.get::<_, i64>(20)? as u64,
        owed: r.get(21)?,
        head: r.get(22)?,
    })
}

#[cfg(test)]
mod diff_tests {
    use super::dump_diff;

    #[test]
    fn a_dump_diff_is_small_and_counts() {
        let want: Vec<String> = (0..1000).map(|i| format!("row {i}")).collect();
        let mut got = want.clone();
        got[7] = "row 7 altered".into();
        let d = dump_diff(&want, &got, 5);
        assert!(d.contains("line 7"), "{d}");
        assert!(d.contains("1 differing line(s)"), "{d}");
        let all: Vec<String> = (0..1000).map(|i| format!("other {i}")).collect();
        let d = dump_diff(&want, &all, 5);
        assert!(d.contains("1000 differing"), "{d}");
        assert!(d.len() < 2000, "{}", d.len());
    }
}

#[cfg(test)]
mod published_world_tests {
    use super::*;
    use std::sync::Barrier;

    fn open() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("store.db")).unwrap();
        (d, s)
    }

    #[test]
    fn the_daemons_connections_sort_in_memory_not_in_temporary_files() {
        fn temp_store(c: &Connection) -> i64 {
            c.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap()
        }
        const MEMORY: i64 = 2;
        let (_d, s) = open();
        assert_eq!(s.write(|c| Ok(temp_store(c))).unwrap(), MEMORY, "writer");
        // Every reader of both sets, held at once so each is a different one.
        mark_thread_interactive();
        let readers: Vec<_> = (0..RESERVED_READERS + READERS)
            .map(|_| s.reader.get("temp_store"))
            .collect();
        for (i, c) in readers.iter().enumerate() {
            assert_eq!(temp_store(c), MEMORY, "reader {i}");
        }
    }

    #[test]
    fn a_store_syncs_every_commit_unless_it_is_told_not_to() {
        let (_d, s) = open();
        assert_eq!(s.synchronous().unwrap(), 2, "FULL");
        s.relax_durability().unwrap();
        assert_eq!(s.synchronous().unwrap(), 0, "OFF");
    }

    #[test]
    fn prune_base_reds_drops_the_rows_the_filter_refuses_and_keeps_the_rest() {
        let (_d, s) = open();
        for task in [5u64, 6, 7] {
            s.put_base_red(&BaseRedWait {
                task,
                suite: "unit".into(),
                kind: "build".into(),
                first_error: "boom".into(),
                base: "abc".into(),
                text: String::new(),
                at_ms: 1,
            })
            .unwrap();
        }
        let gone = s.prune_base_reds(|t| t == 6).unwrap();
        assert_eq!(gone, vec![5, 7]);
        let left: Vec<u64> = s.base_reds().unwrap().iter().map(|b| b.task).collect();
        assert_eq!(left, vec![6]);
        assert!(s.prune_base_reds(|_| true).unwrap().is_empty());
    }

    #[test]
    fn world_returns_while_the_writer_is_blocked() {
        let (_d, s) = open();
        let held = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let (h, r) = (Arc::clone(&held), Arc::clone(&release));
        // Run on the writer thread from another thread: the write call waits for its result.
        let s = Arc::new(s);
        let s2 = Arc::clone(&s);
        let t = std::thread::spawn(move || {
            s2.write(move |_| {
                h.wait();
                r.wait();
                Ok(())
            })
            .unwrap();
        });
        held.wait();
        // The writer is inside the injected write: world() must not queue behind it.
        let w = s.world().unwrap();
        let _ = w.tasks.len();
        release.wait();
        t.join().unwrap();
    }

    #[test]
    fn two_readers_hold_a_connection_at_once() {
        let (_d, s) = open();
        let s = Arc::new(s);
        let both = Arc::new(Barrier::new(2));
        let ts: Vec<_> = (0..2)
            .map(|_| {
                let (s, b) = (Arc::clone(&s), Arc::clone(&both));
                std::thread::spawn(move || {
                    s.with_reader(|c| {
                        // Reached only when both threads are inside a read at once.
                        b.wait();
                        last_seq(c).unwrap();
                    })
                })
            })
            .collect();
        for t in ts {
            t.join().unwrap();
        }
    }
}

/// A failing name without the runner's note after it: `s14 (over 900 s)` is `s14`. `None` for a
/// script that never ran (`s12 (not run: ...)`): that is no red of its own.
pub fn red_run_name(name: &str) -> Option<String> {
    let n = name.trim();
    if n.contains("(not run") {
        return None;
    }
    let base = match n.find(" (") {
        Some(i) if n.ends_with(')') => &n[..i],
        _ => n,
    };
    (!base.is_empty()).then(|| base.to_string())
}

/// The names a red run is counted by (`debt_red_run`): notes stripped, scripts that never ran
/// dropped, sorted, no duplicates. Two runs that fail on the same tests count as the same red
/// whatever note each carried.
pub fn red_run_names(tests: &[String]) -> Vec<String> {
    let mut v: Vec<String> = tests.iter().filter_map(|t| red_run_name(t)).collect();
    v.sort();
    v.dedup();
    v
}
