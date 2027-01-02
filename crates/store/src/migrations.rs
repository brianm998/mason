// SPDX-License-Identifier: GPL-3.0-or-later

use rusqlite::Connection;

/// Each step takes the schema from version `i` to `i + 1`.
const STEPS: &[&str] = &[
    // 1: the append-only log.
    "CREATE TABLE events (
         seq     INTEGER PRIMARY KEY AUTOINCREMENT,
         at      INTEGER NOT NULL,
         kind    TEXT NOT NULL,
         payload TEXT NOT NULL
     );
     CREATE TRIGGER events_no_update BEFORE UPDATE ON events
         BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
     CREATE TRIGGER events_no_delete BEFORE DELETE ON events
         BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
     CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    // 2: projections, rebuilt from the log.
    "CREATE TABLE projects (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
     CREATE TABLE tasks (
         id              INTEGER PRIMARY KEY,
         project         INTEGER NOT NULL,
         title           TEXT NOT NULL,
         state           TEXT NOT NULL,
         activity_kind   TEXT NOT NULL,
         activity_detail TEXT NOT NULL,
         priority        TEXT NOT NULL,
         enqueued_at     INTEGER NOT NULL,
         failures        INTEGER NOT NULL,
         decision        INTEGER
     );
     CREATE INDEX tasks_by_state ON tasks(state);
     CREATE TABLE decisions (
         id       INTEGER PRIMARY KEY,
         task     INTEGER NOT NULL,
         question TEXT NOT NULL,
         answer   TEXT
     );
     INSERT OR REPLACE INTO meta(key, value) VALUES ('projected_seq', '0');",
    // 3: bugs the reconcile sweep filed, when it found something the event
    // path missed. Not part of the event log: they describe the pipeline, not
    // a task.
    "CREATE TABLE bugs (
         id     INTEGER PRIMARY KEY AUTOINCREMENT,
         at     INTEGER NOT NULL,
         kind   TEXT NOT NULL,
         detail TEXT NOT NULL
     );",
    // 4: definitions a task can be pinned to, configuration overrides (runtime,
    // each with an owner and an expiry, and per task), and the step, route and
    // definition on the task projection. The projection is rebuilt from the log
    // on the next open so the new columns fill in.
    "CREATE TABLE definitions (
         hash TEXT PRIMARY KEY,
         text TEXT NOT NULL,
         at   INTEGER NOT NULL
     );
     CREATE TABLE overrides (
         id         INTEGER PRIMARY KEY AUTOINCREMENT,
         project    TEXT NOT NULL,
         key        TEXT NOT NULL,
         value      TEXT NOT NULL,
         owner      TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         expires_at INTEGER NOT NULL
     );
     CREATE TABLE task_overrides (
         task       INTEGER NOT NULL,
         key        TEXT NOT NULL,
         value      TEXT NOT NULL,
         owner      TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         PRIMARY KEY (task, key)
     );
     ALTER TABLE tasks ADD COLUMN step  TEXT NOT NULL DEFAULT '';
     ALTER TABLE tasks ADD COLUMN route TEXT NOT NULL DEFAULT '';
     ALTER TABLE tasks ADD COLUMN def   TEXT NOT NULL DEFAULT '';
     UPDATE meta SET value = '0' WHERE key = 'projected_seq';",
    // 5: the testing system's memory. Evidence per tree hash and suite (so
    // identical code never tests twice), baseline failures per base commit,
    // the flaky log, debts (what was skipped by force and not yet paid),
    // quarantine (always with an owner and an expiry), and each task's closing
    // verdict. Not part of the event log: they describe code, not a task's
    // progress, and evidence outlives any one task.
    "CREATE TABLE evidence (
         tree     TEXT NOT NULL,
         suite    TEXT NOT NULL,
         executed INTEGER NOT NULL,
         passed   INTEGER NOT NULL,
         at       INTEGER NOT NULL,
         task     INTEGER NOT NULL,
         PRIMARY KEY (tree, suite)
     );
     CREATE TABLE baselines (
         base     TEXT NOT NULL,
         suite    TEXT NOT NULL,
         failing  TEXT NOT NULL,
         names    TEXT NOT NULL,
         executed INTEGER NOT NULL,
         at       INTEGER NOT NULL,
         PRIMARY KEY (base, suite)
     );
     CREATE TABLE flaky (
         id    INTEGER PRIMARY KEY AUTOINCREMENT,
         at    INTEGER NOT NULL,
         suite TEXT NOT NULL,
         test  TEXT NOT NULL,
         task  INTEGER NOT NULL
     );
     CREATE TABLE debts (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         at       INTEGER NOT NULL,
         task     INTEGER NOT NULL,
         project  TEXT NOT NULL,
         scope    TEXT NOT NULL,
         reason   TEXT NOT NULL,
         owner    TEXT NOT NULL,
         deferred INTEGER NOT NULL,
         status   TEXT NOT NULL,
         paid_at  INTEGER
     );
     CREATE TABLE quarantine (
         suite      TEXT NOT NULL,
         test       TEXT NOT NULL,
         owner      TEXT NOT NULL,
         expires_at INTEGER NOT NULL,
         reason     TEXT NOT NULL,
         at         INTEGER NOT NULL,
         PRIMARY KEY (suite, test)
     );
     CREATE TABLE closings (
         task    INTEGER PRIMARY KEY,
         verdict TEXT NOT NULL,
         note    TEXT NOT NULL,
         at      INTEGER NOT NULL
     );",
    // 6: the owner's interventions (the metric's numerator), pauses (runtime
    // overrides with an owner and an expiry, per project or global), and alerts
    // tied to live conditions (raised when a condition appears, cleared when it
    // goes). Like the testing tables, these describe the pipeline rather than a
    // task's progress, so they are not in the event log.
    "CREATE TABLE interventions (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         at      INTEGER NOT NULL,
         kind    TEXT NOT NULL,
         task    INTEGER,
         project TEXT NOT NULL,
         who     TEXT NOT NULL,
         detail  TEXT NOT NULL,
         reason  TEXT NOT NULL
     );
     CREATE TABLE pauses (
         id         INTEGER PRIMARY KEY AUTOINCREMENT,
         project    TEXT NOT NULL,
         mode       TEXT NOT NULL,
         owner      TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         expires_at INTEGER NOT NULL
     );
     CREATE TABLE alerts (
         key        TEXT PRIMARY KEY,
         kind       TEXT NOT NULL,
         text       TEXT NOT NULL,
         since      INTEGER NOT NULL,
         cleared_at INTEGER
     );",
    // 7: landing (Part 9). Batches the landing engine formed and how each
    // ended; a freeze per project (the post-land tier went red: only fixes
    // land until it is green again); and the owner's land-now and force marks,
    // which a task carries into the queue. Like debts, these describe the
    // pipeline rather than a task's progress, so they are not in the event log.
    "CREATE TABLE batches (
         id          INTEGER PRIMARY KEY AUTOINCREMENT,
         project     TEXT NOT NULL,
         at          INTEGER NOT NULL,
         finished_at INTEGER,
         phase       TEXT NOT NULL,
         tasks       TEXT NOT NULL,
         landed      TEXT NOT NULL DEFAULT '',
         parked      TEXT NOT NULL DEFAULT '',
         note        TEXT NOT NULL DEFAULT '',
         head        TEXT NOT NULL DEFAULT ''
     );
     CREATE TABLE freezes (
         project  TEXT PRIMARY KEY,
         since    INTEGER NOT NULL,
         reason   TEXT NOT NULL,
         fix_task INTEGER
     );
     CREATE TABLE landing_flags (
         task  INTEGER PRIMARY KEY,
         kind  TEXT NOT NULL,
         at    INTEGER NOT NULL,
         owner TEXT NOT NULL
     );",
    // 8: what a batch put on the outside (candidate refs for CI, pull
    // requests), so that whatever a crash leaves there is found and removed
    // on restart, and the tracker's items, with what the tracker last said.
    "CREATE TABLE landing_refs (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         batch   INTEGER NOT NULL,
         project TEXT NOT NULL,
         kind    TEXT NOT NULL,
         name    TEXT NOT NULL,
         number  INTEGER,
         at      INTEGER NOT NULL,
         removed INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE tracker_items (
         project  TEXT NOT NULL,
         number   INTEGER NOT NULL,
         task     INTEGER NOT NULL,
         title    TEXT NOT NULL,
         body     TEXT NOT NULL,
         priority TEXT NOT NULL,
         open     INTEGER NOT NULL,
         mirrored TEXT NOT NULL DEFAULT '',
         PRIMARY KEY (project, number)
     );",
    // 9: self-change holds (Part 13): a change to MASON's own repository that
    // touches a gate, guard, budget, verdict or trust rule (or weakens one) waits
    // here for the owner, and the approval is for that exact diff.
    "CREATE TABLE self_holds (
         task        INTEGER PRIMARY KEY,
         diff_hash   TEXT NOT NULL,
         reasons     TEXT NOT NULL,
         at          INTEGER NOT NULL,
         approved_by TEXT,
         approved_at INTEGER
     );",
    // 10: the dependencies the tracker last said an issue has (issue number to
    // blocker issue number), so a change there can be told from an `--after`
    // edge and applied to the task.
    "CREATE TABLE tracker_deps (
         project        TEXT NOT NULL,
         number         INTEGER NOT NULL,
         blocker_number INTEGER NOT NULL,
         PRIMARY KEY (project, number, blocker_number)
     );",
    // 11: numbers MASON hands out (decision records and exit scripts / stage notes), one
    // row per task and kind. A number is never given twice, not even after the task that
    // held it is cancelled (the row is kept, marked released).
    "CREATE TABLE number_reservations (
         task     INTEGER NOT NULL,
         kind     TEXT NOT NULL CHECK (kind IN ('decision', 'exit')),
         number   INTEGER NOT NULL,
         released INTEGER NOT NULL DEFAULT 0,
         at       INTEGER NOT NULL,
         PRIMARY KEY (task, kind),
         UNIQUE (kind, number)
     );",
    // 12: the live progress of each open step run (written every few seconds, so a restart
    // shows the same figures and counts on from there), its sub-counts, and the final counts
    // of successful runs (the history the typical figures come from).
    "CREATE TABLE step_progress (
         run            INTEGER PRIMARY KEY,
         task           INTEGER NOT NULL,
         step           TEXT NOT NULL,
         unit           TEXT NOT NULL,
         done           INTEGER NOT NULL,
         done_src       INTEGER NOT NULL,
         total          INTEGER NOT NULL,
         total_src      INTEGER NOT NULL,
         message        TEXT NOT NULL,
         lines          INTEGER NOT NULL,
         bytes          INTEGER NOT NULL,
         marks          TEXT NOT NULL,
         last_output_ms INTEGER NOT NULL,
         started_ms     INTEGER NOT NULL,
         updated_at     INTEGER NOT NULL
     );
     CREATE INDEX step_progress_task ON step_progress(task);
     CREATE TABLE step_progress_subs (
         run       INTEGER NOT NULL,
         name      TEXT NOT NULL,
         unit      TEXT NOT NULL,
         done      INTEGER NOT NULL,
         done_src  INTEGER NOT NULL,
         total     INTEGER NOT NULL,
         total_src INTEGER NOT NULL,
         PRIMARY KEY (run, name)
     );
     CREATE TABLE step_history (
         run     INTEGER PRIMARY KEY,
         task    INTEGER NOT NULL,
         project TEXT NOT NULL,
         step    TEXT NOT NULL,
         done    INTEGER NOT NULL,
         lines   INTEGER NOT NULL,
         at      INTEGER NOT NULL
     );
     CREATE INDEX step_history_step ON step_history(project, step);",
    // 13: the longest quiet gap of each successful run, for the "no output for" threshold (s49).
    "ALTER TABLE step_history ADD COLUMN gap_ms INTEGER NOT NULL DEFAULT 0;\n     ALTER TABLE step_progress ADD COLUMN max_gap_ms INTEGER NOT NULL DEFAULT 0;",
    // 14: what each step run actually launched (s63): the requested tier and level, the real
    // model and effort passed to the CLI, where each came from, and the model the CLI reported.
    // Written by the daemon beside step_progress; not rebuilt by event replay.
    "CREATE TABLE step_launches (
         run             INTEGER NOT NULL,
         seq             INTEGER NOT NULL,
         task            INTEGER NOT NULL,
         step            TEXT NOT NULL,
         kind            TEXT NOT NULL,
         tier            TEXT NOT NULL,
         level           TEXT NOT NULL,
         req_model       TEXT NOT NULL,
         req_effort      TEXT NOT NULL,
         model           TEXT NOT NULL,
         effort          TEXT NOT NULL,
         provider        TEXT NOT NULL,
         model_from      TEXT NOT NULL,
         effort_from     TEXT NOT NULL,
         retry_n         INTEGER NOT NULL,
         retry_max       INTEGER NOT NULL,
         moved_up_from   TEXT NOT NULL,
         overridden      INTEGER NOT NULL,
         reported_model  TEXT NOT NULL,
         at_ms           INTEGER NOT NULL,
         PRIMARY KEY (run, seq)
     );
     CREATE INDEX step_launches_task ON step_launches(task);",
    // 15: proposals (Part 13). A proposal is a task plus this row: what the agent saw (evidence),
    // where it was routed, the key it was deduplicated on, and what has been done with it. An
    // improvement the owner asked for (source 'owner') is the same row with a branch.
    "CREATE TABLE proposals (
         task          INTEGER PRIMARY KEY,
         project       TEXT NOT NULL,
         source        TEXT NOT NULL,
         severity      TEXT NOT NULL,
         route         TEXT NOT NULL,
         filed_by      INTEGER,
         title         TEXT NOT NULL,
         body          TEXT NOT NULL,
         evidence      TEXT NOT NULL,
         key           TEXT NOT NULL,
         status        TEXT NOT NULL DEFAULT 'open',
         reject_reason TEXT NOT NULL DEFAULT '',
         publish_state TEXT NOT NULL DEFAULT 'local',
         access        TEXT NOT NULL DEFAULT '',
         branch        TEXT NOT NULL DEFAULT '',
         pr            INTEGER,
         pr_state      TEXT NOT NULL DEFAULT '',
         at            INTEGER NOT NULL
     );
     CREATE INDEX proposals_project_at ON proposals(project, at);
     CREATE INDEX proposals_filed_by ON proposals(filed_by);",
    // 16: LLM usage (s64). The latest snapshot per account (kept across a restart), a bounded
    // history of window readings (the trend), and the tokens and cost of each step attempt as
    // the provider reported them (NULL: not reported, never 0).
    "CREATE TABLE usage_latest (
         account  TEXT PRIMARY KEY,
         at       INTEGER NOT NULL,
         snapshot TEXT NOT NULL
     );
     CREATE TABLE usage_readings (
         account     TEXT NOT NULL,
         win         TEXT NOT NULL,
         at          INTEGER NOT NULL,
         utilization REAL,
         resets_at   INTEGER,
         state       TEXT NOT NULL
     );
     CREATE INDEX usage_readings_win ON usage_readings(account, win, at);
     CREATE TABLE usage_runs (
         attempt      TEXT PRIMARY KEY,
         task         INTEGER NOT NULL,
         project      TEXT NOT NULL,
         step         TEXT NOT NULL,
         account      TEXT NOT NULL,
         model        TEXT,
         input        INTEGER,
         output       INTEGER,
         cache_read   INTEGER,
         cache_create INTEGER,
         cost_usd     REAL,
         at           INTEGER NOT NULL
     );
     CREATE INDEX usage_runs_at ON usage_runs(at);
     CREATE INDEX usage_runs_task ON usage_runs(task);",
    // 17: introspection and recurring jobs (Part 14). `step_attempts` is one row per step
    // attempt, written when the attempt ends, with the failure signature: the history the
    // detectors read. `findings` links a detector's or the analyst's proposal to the metric it
    // expects to move, and keeps the verdict. `schedules` remembers when each recurring job last
    // ran and the failures its baseline has accepted. `triage_samples` is the owner's review
    // queue for the optional triage agent.
    "CREATE TABLE step_attempts (
         id        INTEGER PRIMARY KEY AUTOINCREMENT,
         task      INTEGER NOT NULL,
         project   TEXT NOT NULL,
         step      TEXT NOT NULL,
         outcome   TEXT NOT NULL,
         reason    TEXT NOT NULL,
         signature TEXT NOT NULL,
         retry_n   INTEGER NOT NULL,
         at        INTEGER NOT NULL
     );
     CREATE INDEX step_attempts_at ON step_attempts(at);
     CREATE INDEX step_attempts_task ON step_attempts(task);
     CREATE TABLE findings (
         id         INTEGER PRIMARY KEY AUTOINCREMENT,
         rule       TEXT NOT NULL,
         subject    TEXT NOT NULL,
         project    TEXT NOT NULL,
         metric     TEXT NOT NULL,
         title      TEXT NOT NULL,
         task       INTEGER NOT NULL,
         before_num REAL NOT NULL,
         before_den REAL NOT NULL,
         before_n   INTEGER NOT NULL,
         at         INTEGER NOT NULL,
         verdict    TEXT NOT NULL DEFAULT '',
         verdict_text TEXT NOT NULL DEFAULT '',
         after_num  REAL NOT NULL DEFAULT 0,
         after_den  REAL NOT NULL DEFAULT 0,
         after_n    INTEGER NOT NULL DEFAULT 0,
         landed_at  INTEGER NOT NULL DEFAULT 0,
         closed_at  INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX findings_task ON findings(task);
     CREATE TABLE schedules (
         name     TEXT PRIMARY KEY,
         project  TEXT NOT NULL,
         kind     TEXT NOT NULL,
         every_ms INTEGER NOT NULL,
         last_run INTEGER NOT NULL DEFAULT 0,
         last_task INTEGER,
         last_status TEXT NOT NULL DEFAULT '',
         baseline TEXT,
         runs     INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE triage_samples (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         task     INTEGER NOT NULL,
         question TEXT NOT NULL,
         action   TEXT NOT NULL,
         answer   TEXT NOT NULL,
         evidence TEXT NOT NULL,
         status   TEXT NOT NULL,
         verdict  TEXT NOT NULL DEFAULT '',
         at       INTEGER NOT NULL
      );",
    // 18: account holds (s67). One row per held account, so a restart during a hold keeps it;
    // and the warnings already given (one per window per reset).
    "CREATE TABLE account_holds (
         account    TEXT PRIMARY KEY,
         kind       TEXT NOT NULL,
         why        TEXT NOT NULL,
         since_ms   INTEGER NOT NULL,
         until_ms   INTEGER,
         backoff_ms INTEGER NOT NULL DEFAULT 0,
         probe_ms   INTEGER NOT NULL DEFAULT 0,
         by         TEXT NOT NULL DEFAULT 'pipeline'
     );
     CREATE TABLE account_warnings (
         account   TEXT NOT NULL,
         win       TEXT NOT NULL,
         resets_at INTEGER NOT NULL,
         at_ms     INTEGER NOT NULL,
         PRIMARY KEY (account, win, resets_at)
     );",
    // 18: notifications (Part 19). An alert can be acknowledged (which stops its noise but not
    // its visibility) and is reminded at most once. `deliveries` is every attempt to reach the
    // owner by a channel, so a notice is sent once and a reminder once. `announcements` is the
    // queue of sentences for whichever device speaks; its unique key makes an announcement
    // happen once however often the dispatcher looks.
    "ALTER TABLE alerts ADD COLUMN acked_at INTEGER;
     ALTER TABLE alerts ADD COLUMN reminded_at INTEGER;
     CREATE TABLE deliveries (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         alert    TEXT NOT NULL,
         since    INTEGER NOT NULL,
         channel  TEXT NOT NULL,
         delivery TEXT NOT NULL,
         ok       INTEGER NOT NULL,
         detail   TEXT NOT NULL,
         at       INTEGER NOT NULL
     );
     CREATE INDEX deliveries_alert ON deliveries(alert, since);
     CREATE TABLE announcements (
         id         INTEGER PRIMARY KEY AUTOINCREMENT,
         key        TEXT NOT NULL UNIQUE,
         kind       TEXT NOT NULL,
         sentence   TEXT NOT NULL,
         sound      INTEGER NOT NULL,
         speech     INTEGER NOT NULL,
         created_at INTEGER NOT NULL,
         taken_at   INTEGER,
         taken_by   TEXT
     );",
    // 19: paired devices (s24). Only the SHA-256 of a token is kept; the token is shown once.
    "CREATE TABLE devices (
         id           INTEGER PRIMARY KEY AUTOINCREMENT,
         name         TEXT NOT NULL,
         role         TEXT NOT NULL,
         token_sha256 TEXT NOT NULL UNIQUE,
         created_at   INTEGER NOT NULL,
         last_seen    INTEGER,
         revoked_at   INTEGER
     );",
    // 20: step hosts that were lost without an exit record (s66): what was known about each,
    // and whether the step was re-run on a fresh host. Written by the daemon; not rebuilt
    // by event replay.
    "CREATE TABLE step_host_losses (
         host_id    TEXT PRIMARY KEY,
         task       INTEGER NOT NULL,
         run        INTEGER NOT NULL,
         step       TEXT NOT NULL,
         lost_at_ms INTEGER NOT NULL,
         detail     TEXT NOT NULL,
         retried    INTEGER NOT NULL
     );
     CREATE INDEX step_host_losses_task ON step_host_losses(task);
     CREATE INDEX step_host_losses_at ON step_host_losses(lost_at_ms);",
    // 21: owner overrides of an imported task's blockers (s75), and the relationship the
    // tracker last reported for each issue (to tell when it changed). Written by the daemon;
    // like tracker_deps they are not rebuilt by event replay. kind: 'release' (the owner
    // released a blocker GitHub lists) or 'add' (the owner added a blocker GitHub does not).
    "CREATE TABLE tracker_overrides (
         project       TEXT NOT NULL,
         number        INTEGER NOT NULL,
         blocker_task  INTEGER NOT NULL,
         kind          TEXT NOT NULL CHECK (kind IN ('release', 'add')),
         at            INTEGER NOT NULL,
         PRIMARY KEY (project, number, blocker_task)
     );
     CREATE TABLE tracker_relationship (
         project        TEXT NOT NULL,
         number         INTEGER NOT NULL,
         blocker_number INTEGER NOT NULL,
         PRIMARY KEY (project, number, blocker_number)
     );
     CREATE TABLE tracker_relationship_seen (
         project TEXT NOT NULL,
         number  INTEGER NOT NULL,
         PRIMARY KEY (project, number)
     );",
    // 22: the last green count of a suite for a base commit (s70), the expected
    // total of a live test count. Kept apart from `evidence` (keyed by tree).
    "CREATE TABLE suite_green (
         project  TEXT NOT NULL,
         suite    TEXT NOT NULL,
         base     TEXT NOT NULL,
         executed INTEGER NOT NULL,
         at_ms    INTEGER NOT NULL,
         PRIMARY KEY (project, suite, base)
     );",
    // 23: the tokens each running step run's LLM sessions have used (s76): one tally per
    // output stream, as `stream=in,out,cache_read,cache_write,cost;...` (an empty field is
    // a figure not reported). Additive; a row from before has none.
    "ALTER TABLE step_progress ADD COLUMN tokens TEXT NOT NULL DEFAULT '';",
    // 24: whether each imported issue carried the project's label at the last look (s136,
    // decision 0131). NULL: not looked at since. Additive.
    "ALTER TABLE tracker_items ADD COLUMN labelled INTEGER;",
    // 25: the base-branch CI watch (s154, decision 0149): what it last saw, per project, as
    // text the daemon reads and writes; and who set each freeze, so the post-land tier going
    // green does not lift a freeze that the CI watch holds, and the other way round.
    "CREATE TABLE ci_watch (
         project TEXT PRIMARY KEY,
         state   TEXT NOT NULL,
         at      INTEGER NOT NULL
     );
     ALTER TABLE freezes ADD COLUMN source TEXT NOT NULL DEFAULT 'post-land';",
    // 26: the CI run a `ci` schedule is following (s175, decision 0170), as text the daemon
    // reads and writes; empty when none. Additive.
    "ALTER TABLE schedules ADD COLUMN follow TEXT NOT NULL DEFAULT '';",
    // 27: what a test command did on an exact content tree (s179, decision 0174), for the
    // single-command path that has no suites: keyed by the tree and a hash of the resolved
    // command text. `green` 1: passed (reused instead of run again); 0: red with the failing
    // tests in `names`. `source` says who ran it. Additive.
    "CREATE TABLE command_runs (
         tree   TEXT NOT NULL,
         cmd    TEXT NOT NULL,
         green  INTEGER NOT NULL,
         source TEXT NOT NULL,
         names  TEXT NOT NULL,
         at     INTEGER NOT NULL,
         PRIMARY KEY (tree, cmd)
     );",
    // 28: when a task first joined the landing queue for a landing run (s184, decision 0179),
    // so a restart does not start its batch window over. Additive.
    "CREATE TABLE landing_submitted (
         task  INTEGER NOT NULL,
         run   INTEGER NOT NULL,
         at_ms INTEGER NOT NULL,
         PRIMARY KEY (task, run)
     );",
    // 29: a test that failed on every run of a task's test step (s282), one row per task, test
    // and suite (or step) name, so a test red across several different tasks can be told from
    // one task's retries. Next to `flaky`. Additive.
    "CREATE TABLE persistent_red (
         suite TEXT NOT NULL,
         test  TEXT NOT NULL,
         task  INTEGER NOT NULL,
         at    INTEGER NOT NULL,
         PRIMARY KEY (suite, test, task)
     );",
    // 30: the quarantine table becomes the known-red ledger (s230, decision 0225). `source`
    // is owner (manual, with an expiry), base (seen red at the merge base) or exhausted;
    // an entry with a `fix_task` has no expiry (expires_at is the far future) because a
    // run that proves the test green lifts it. Additive.
    "ALTER TABLE quarantine ADD COLUMN source TEXT NOT NULL DEFAULT 'owner';
     ALTER TABLE quarantine ADD COLUMN fix_task INTEGER;
     ALTER TABLE quarantine ADD COLUMN first_base TEXT NOT NULL DEFAULT '';
     ALTER TABLE quarantine ADD COLUMN last_seen_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE quarantine ADD COLUMN note TEXT NOT NULL DEFAULT '';",
    // 31: what a suite did at a base commit beyond its failing names (s246, decision 0241): the
    // build's first error, whether the run proved nothing, whether it was red, and the first
    // error line of a red run. `complete` 1 marks a row written with all of that; an older row
    // has 0 and is worked out again when a comparison needs it. And the base-red wait of a task
    // (one row per task), so that a restarted daemon finds the wait again. Additive.
    "ALTER TABLE baselines ADD COLUMN build_error TEXT NOT NULL DEFAULT '';
     ALTER TABLE baselines ADD COLUMN vacuous INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE baselines ADD COLUMN red INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE baselines ADD COLUMN first_error TEXT NOT NULL DEFAULT '';
     ALTER TABLE baselines ADD COLUMN complete INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE base_red (
         task       INTEGER PRIMARY KEY,
         suite      TEXT NOT NULL,
         kind       TEXT NOT NULL,
         first_error TEXT NOT NULL,
         base       TEXT NOT NULL,
         text       TEXT NOT NULL,
         at_ms      INTEGER NOT NULL
     );",
    // 32: the retries the daemon made by itself after a failure outside the code (s247), so a
    // restart neither forgets nor repeats them. Additive.
    "CREATE TABLE auto_retries (
         id     INTEGER PRIMARY KEY AUTOINCREMENT,
         task   INTEGER NOT NULL,
         at_ms  INTEGER NOT NULL,
         reason TEXT NOT NULL
     );
     CREATE INDEX auto_retries_task ON auto_retries(task, at_ms);",
    // 33: the tests a suite has been seen to pass (s253, decision 0248), one row per suite and test,
    // so that a name a parser took from a log line, which never passes, cannot be quarantined.
    // Additive.
    "CREATE TABLE seen_passing (
         suite TEXT NOT NULL,
         test  TEXT NOT NULL,
         at    INTEGER NOT NULL,
         PRIMARY KEY (suite, test)
     );",
    // 34: what a diagnosis session said about a task that failed on its own code (s250, decision
    // 0245): at most two per task, counted here so a restart does not allow a third. `status`
    // is pending (a card waits for the owner), applied, dismissed or none (nothing to apply).
    // Additive.
    "CREATE TABLE diagnoses (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         task    INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL,
         verdict TEXT NOT NULL,
         args    TEXT NOT NULL,
         status  TEXT NOT NULL,
         decided_ms INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX diagnoses_task ON diagnoses(task);",
    // 35: an explorer closed a task with no change and the owner may veto it (s254, decision
    // 0249): one row per task until it is closed, reopened or the task is gone. `deadline_ms`
    // is when it closes by itself. Additive.
    "CREATE TABLE explore_closes (
         task        INTEGER PRIMARY KEY,
         kind        TEXT NOT NULL,
         duplicate_of INTEGER,
         evidence    TEXT NOT NULL,
         deadline_ms INTEGER NOT NULL,
         at_ms       INTEGER NOT NULL
     );",
    // 36: how long a suite's build and run took, the last few of each (s385), so the scheduler
    // can let short work run while the machine drains for an exclusive request. Additive.
    "CREATE TABLE suite_times (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         phase   TEXT NOT NULL,
         ms      INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX suite_times_key ON suite_times(project, suite, phase, at_ms);",
    // 37: how a debt was paid and what it waits on (s393): `how` is the proof text of a paid
    // debt, `landed` the commit its task landed (empty: not known, so it never closes by itself),
    // `tried_at` when the idle run last tried it (0: never). Additive.
    "ALTER TABLE debts ADD COLUMN how TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN landed TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN tried_at INTEGER NOT NULL DEFAULT 0;",
    // 38: which rule chose a proposal's disposition (s295, decision 0289). Additive.
    "ALTER TABLE proposals ADD COLUMN decided_by TEXT NOT NULL DEFAULT '';",
    // 39: the owner's chat sessions with an agent (s364, decision 0357) and their messages.
    // `task` is NULL for a session about no task. `state` is open, working or ended. Additive.
    "CREATE TABLE owner_sessions (
         id          INTEGER PRIMARY KEY AUTOINCREMENT,
         task        INTEGER,
         kind        TEXT NOT NULL,
         account     TEXT NOT NULL,
         adapter_session TEXT NOT NULL DEFAULT '',
         opened_by   TEXT NOT NULL,
         opened_ms   INTEGER NOT NULL,
         last_ms     INTEGER NOT NULL,
         turns       INTEGER NOT NULL DEFAULT 0,
         state       TEXT NOT NULL,
         ended_ms    INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX owner_sessions_task ON owner_sessions(task);
     CREATE TABLE owner_messages (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         session INTEGER NOT NULL,
         role    TEXT NOT NULL,
         text    TEXT NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX owner_messages_session ON owner_messages(session, id);",
    // 40: what pipeline self-correction did (s432, decision 0425): daemon starts, each health
    // check, each session and its verdict, one row each. Additive.
    "CREATE TABLE health_log (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         at_ms   INTEGER NOT NULL,
         kind    TEXT NOT NULL,
         key     TEXT NOT NULL DEFAULT '',
         session INTEGER,
         detail  TEXT NOT NULL DEFAULT ''
     );
     CREATE INDEX health_log_kind ON health_log(kind, at_ms);",
    // 41: the APNs token a paired iPhone or iPad registered for itself (s460, decision 0453),
    // and which Apple host it belongs to (`sandbox` or `production`). Additive, nullable.
    "ALTER TABLE devices ADD COLUMN push_token TEXT;
     ALTER TABLE devices ADD COLUMN push_env TEXT;",
    // 42: a hash of the suite's definition on each baseline (s478), so a baseline may be
    // reused at a later base only while the suite is defined the same way. Additive; an older
    // row has '' and is never reused.
    "ALTER TABLE baselines ADD COLUMN def_hash TEXT NOT NULL DEFAULT '';",
    // 43: a suite that went green at a base with known-red tests skipped (s476, decision 0469):
    // the base, the count that ran, and the skipped tests, one per line. Not the whole suite's
    // green, so kept apart from `suite_green`.
    "CREATE TABLE suite_skip_green (
         project  TEXT NOT NULL,
         suite    TEXT NOT NULL,
         base     TEXT NOT NULL,
         executed INTEGER NOT NULL,
         skipped  TEXT NOT NULL,
         at_ms    INTEGER NOT NULL,
         PRIMARY KEY (project, suite, base)
     );",
    // 44: the result of each full `run_check` of a develop step (s511, decision 0504): one row
    // per run, `tests` the failing tests as `suite<TAB>test` lines (empty when green or when no
    // name could be read). Read to tell an agent going round in circles on the same failing
    // tests. Additive.
    "CREATE TABLE check_runs (
         id    INTEGER PRIMARY KEY AUTOINCREMENT,
         task  INTEGER NOT NULL,
         run   INTEGER NOT NULL,
         at_ms INTEGER NOT NULL,
         green INTEGER NOT NULL,
         tests TEXT NOT NULL
     );
     CREATE INDEX check_runs_task ON check_runs(task, id);",
    // 39: how long each test took in a finished run of a suite (s634), the last few per test,
    // so the slowest tests can be listed. Additive.
    "CREATE TABLE test_times (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         test    TEXT NOT NULL,
         ms      INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX test_times_key ON test_times(project, suite, test, at_ms);",
    // The run time of each test executable of a cargo run (s649), for the test step's lane.
    "CREATE TABLE target_times (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         target  TEXT NOT NULL,
         ms      INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX target_times_key ON target_times(project, suite, target, at_ms);",
    // (#677) a task's own greens per suite and definition hash, kept across rounds so a later
    // round can reuse one when nothing since touches the suite (#677). Evidence is by tree
    // and loses which task, round and definition it came from.
    "CREATE TABLE task_greens (
         task     INTEGER NOT NULL,
         suite    TEXT NOT NULL,
         def_hash TEXT NOT NULL,
         tree     TEXT NOT NULL,
         step_run INTEGER NOT NULL,
         executed INTEGER NOT NULL,
         passed   INTEGER NOT NULL,
         at       INTEGER NOT NULL,
         PRIMARY KEY (task, suite, tree)
     );",
    // 57: what a landing batch's verification run found (s705, decision 0698), keyed by the
    // project, the base tip, the batch's tasks with their branch heads and the suite or test
    // filter the run used. A batch formed again over the same base and heads (after an update
    // took over) reuses it instead of running again. `detail` is the daemon's own encoding of
    // the failing suites, tests and notes. Additive.
    "CREATE TABLE batch_runs (
         project TEXT NOT NULL,
         base    TEXT NOT NULL,
         tasks   TEXT NOT NULL,
         filter  TEXT NOT NULL,
         green   INTEGER NOT NULL,
         detail  TEXT NOT NULL,
         at_ms   INTEGER NOT NULL,
         PRIMARY KEY (project, base, tasks, filter)
     );",
    // What each cargo test executable was last built from when it ran (s707): the input key of
    // a green or red run. A green with the same key is not run again. Additive.
    "CREATE TABLE target_runs (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         target  TEXT NOT NULL,
         key     TEXT NOT NULL,
         state   TEXT NOT NULL CHECK (state IN ('green', 'red')),
         tests   INTEGER NOT NULL,
         tree    TEXT NOT NULL,
         task    INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL,
         PRIMARY KEY (project, suite, target, key)
     );",
    // The record of full tests (s782, decision 0775): which base commit each one tested, how it
    // started, how it ended and where to look. A row with `finished_ms` 0 is running. Additive.
    "CREATE TABLE full_tests (
         id          INTEGER PRIMARY KEY AUTOINCREMENT,
         project     TEXT NOT NULL,
         schedule    TEXT NOT NULL,
         commit_sha  TEXT NOT NULL,
         trigger     TEXT NOT NULL,
         started_ms  INTEGER NOT NULL,
         finished_ms INTEGER NOT NULL DEFAULT 0,
         verdict     TEXT NOT NULL DEFAULT '',
         link        TEXT NOT NULL DEFAULT ''
     );
     CREATE INDEX full_tests_by_schedule ON full_tests(project, schedule, id);",
    // 46: the last red run of a suite on a project's base branch (#774): the base it ran at,
    // the failing tests one per line (empty when none could be named) and when. Read by the
    // idle debt pass so a suite that was red is not run again for debts on every new tip.
    "CREATE TABLE suite_red (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         base    TEXT NOT NULL,
         tests   TEXT NOT NULL,
         at_ms   INTEGER NOT NULL,
         PRIMARY KEY (project, suite)
     );",
    // When each batch entered each phase (s788), so the monitor can say how long a batch has
    // been in its state and how long that state usually takes; and the split round it is in.
    // Additive.
    "CREATE TABLE batch_phases (
         batch INTEGER NOT NULL,
         phase TEXT NOT NULL,
         at    INTEGER NOT NULL
     );
     CREATE INDEX batch_phases_batch ON batch_phases(batch);
     ALTER TABLE batches ADD COLUMN round INTEGER NOT NULL DEFAULT 0;",
    // The nodes this coordinator is paired with (docs/multi-machine-nodes-plan.md, §3.3): who
    // they are and the fingerprint of the certificate each presents. A fingerprint is public;
    // no secret is kept. Additive, so an older runtime still opens the database.
    "CREATE TABLE nodes (
         nid         TEXT PRIMARY KEY,
         name        TEXT NOT NULL UNIQUE,
         host        TEXT NOT NULL,
         port        INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         paired_at   INTEGER NOT NULL
     );",
    // A red develop that gets fixed (#1023). A baseline row may be partial: only the tests of an
    // earlier red baseline were run at a newer tip, so it says nothing of the rest of the suite
    // and is never a whole-suite cache. `red_sightings` holds the tests a task's last check of a
    // suite failed; `red_notes` what the agent is told at its next tool result; `red_folds` how
    // often a watcher merged develop into its tree; `red_fix_pending` the fixes a branch has
    // not taken yet. Additive.
    "ALTER TABLE baselines ADD COLUMN partial INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE red_sightings (
         task  INTEGER NOT NULL,
         suite TEXT NOT NULL,
         test  TEXT NOT NULL,
         at_ms INTEGER NOT NULL,
         PRIMARY KEY (task, suite, test)
     );
     CREATE TABLE red_notes (
         id    INTEGER PRIMARY KEY AUTOINCREMENT,
         task  INTEGER NOT NULL,
         text  TEXT NOT NULL,
         at_ms INTEGER NOT NULL
     );
     CREATE TABLE red_folds (
         task INTEGER PRIMARY KEY,
         n    INTEGER NOT NULL
     );
     CREATE TABLE red_fix_pending (
         task     INTEGER PRIMARY KEY,
         tests    TEXT NOT NULL,
         base     TEXT NOT NULL,
         why      TEXT NOT NULL,
         since_ms INTEGER NOT NULL
     );",
    // Each (project, suite, tip, test set) the red-develop watch looked at (#1023), whether or
    // not the run could say anything, so a probe that gave no answer is not repeated until the
    // tip moves, and a restart does not probe the fleet again. Additive.
    "CREATE TABLE red_probes (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         tip     TEXT NOT NULL,
         tests   TEXT NOT NULL,
         at_ms   INTEGER NOT NULL,
         PRIMARY KEY (project, suite, tip, tests)
     );",
    // The size of a suite at a base, from a run at the base itself (s980, #959): the expected
    // total shown for a test step. Apart from `suite_green`, which task runs also write and
    // which gates read; a task's own count must not become another task's total. Additive.
    // Steps are applied by position, so a new one goes last: this one was first merged in the
    // middle, and a database already past it skipped it and re-ran the next.
    "CREATE TABLE suite_size (
         project  TEXT NOT NULL,
         suite    TEXT NOT NULL,
         base     TEXT NOT NULL,
         executed INTEGER NOT NULL,
         at_ms    INTEGER NOT NULL,
         PRIMARY KEY (project, suite, base)
     );",
    // The decision card a diagnosis ends in (s1048, decision 1041): `card` is the card's JSON with
    // each option's action next to it (empty for a row of the older single-verdict shape), and
    // `failed_at` the `state_entered_at` of the failure it diagnosed, so one failure is diagnosed
    // once. Additive.
    "ALTER TABLE diagnoses ADD COLUMN card TEXT NOT NULL DEFAULT '';
     ALTER TABLE diagnoses ADD COLUMN failed_at INTEGER NOT NULL DEFAULT 0;",
    // How full each agent session's context window got (s1108), in tokens: one row per
    // (attempt key, session). Kept beside `usage_runs`; an adapter that reports nothing
    // leaves no row. `at_ms` is when the row was last written. Additive.
    "CREATE TABLE context_runs (
         attempt     TEXT NOT NULL,
         session     TEXT NOT NULL,
         run         INTEGER NOT NULL,
         task        INTEGER NOT NULL,
         project     TEXT NOT NULL,
         step        TEXT NOT NULL,
         peak_used   INTEGER NOT NULL,
         final_used  INTEGER NOT NULL,
         window      INTEGER NOT NULL,
         compactions INTEGER NOT NULL,
         at_ms       INTEGER NOT NULL,
         PRIMARY KEY (attempt, session)
     );
     CREATE INDEX context_runs_at ON context_runs(at_ms);
     CREATE INDEX context_runs_task ON context_runs(task);",
    // A task the owner told to wait for another task (a diagnosis' `wait_for`, s1176, decision
    // 1166): the automatic retry skips it, and it is retried when the other task lands. Additive.
    "CREATE TABLE diagnosis_waits (
         task      INTEGER NOT NULL PRIMARY KEY,
         blocker   INTEGER NOT NULL,
         diagnosis INTEGER NOT NULL,
         at_ms     INTEGER NOT NULL
     );",
    // What the recovery agent entry point decided for a task that failed or stalled (task 1111,
    // decision 1196): one row per decision, so "no agent looked at this" is told from "an agent
    // decided to wait". `brief` is the recovery brief a hand-off leaves on the task. Additive.
    "CREATE TABLE recoveries (
         id        INTEGER PRIMARY KEY AUTOINCREMENT,
         task      INTEGER NOT NULL,
         at_ms     INTEGER NOT NULL,
         cause     TEXT NOT NULL,
         decision  TEXT NOT NULL,
         why       TEXT NOT NULL,
         failed_at INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX recoveries_task ON recoveries(task);
     CREATE TABLE recovery_briefs (
         task  INTEGER NOT NULL PRIMARY KEY,
         at_ms INTEGER NOT NULL,
         brief TEXT NOT NULL
     );",
    // The red jobs of a red full test (s1323), as JSON: what the batch gate checks for open
    // tickets before it narrows past a red. Empty: not recorded. Additive.
    "ALTER TABLE full_tests ADD COLUMN red TEXT NOT NULL DEFAULT '';",
    // (#1289) the tree at which a task's whole test step last went green, and the tests that
    // failed in the rounds since (one row per suite; `tests` is one name per line, empty when
    // the suite was red without names). A later test step runs what changed since that tree
    // plus those reds. Additive.
    "CREATE TABLE task_step_greens (
         task     INTEGER NOT NULL PRIMARY KEY,
         tree     TEXT NOT NULL,
         step_run INTEGER NOT NULL,
         at       INTEGER NOT NULL
     );
     CREATE TABLE task_step_reds (
         task  INTEGER NOT NULL,
         suite TEXT NOT NULL,
         tests TEXT NOT NULL,
         PRIMARY KEY (task, suite)
     );",
    // The last run of a `command` schedule (#1403, decision 1380): the base commit it last
    // succeeded on, how the last run ended, and how many runs in a row have failed.
    "ALTER TABLE schedules ADD COLUMN success_sha TEXT NOT NULL DEFAULT '';
     ALTER TABLE schedules ADD COLUMN exit INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE schedules ADD COLUMN duration_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE schedules ADD COLUMN tail TEXT NOT NULL DEFAULT '';
     ALTER TABLE schedules ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;",
    // (#1384, decision 1401) the base a batch was promoted onto (empty: not recorded), and
    // what the daemon did, or would do, about a batch that turned the base red. Additive.
    "ALTER TABLE batches ADD COLUMN base_tip TEXT NOT NULL DEFAULT '';
     CREATE TABLE revert_log (
         batch   INTEGER PRIMARY KEY,
         project TEXT NOT NULL,
         at      INTEGER NOT NULL,
         action  TEXT NOT NULL,
         red_sha TEXT NOT NULL,
         revert  TEXT NOT NULL,
         detail  TEXT NOT NULL
     );",
    // The wall time of each post-landing re-run of a suite's known-red tests (task 1380,
    // decision 1398), with the test-wait floor it ran under: what `mason report` shows.
    // Additive.
    "CREATE TABLE ledger_runs (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         project  TEXT NOT NULL,
         task     INTEGER NOT NULL,
         suite    TEXT NOT NULL,
         ms       INTEGER NOT NULL,
         floor_s  INTEGER NOT NULL,
         at_ms    INTEGER NOT NULL
     );",
    // (s1418) the crash-service issues that got a task: which task, and the regression it was
    // for (empty: filed while new), so an issue gets one task and each later regression one
    // more. Additive.
    "CREATE TABLE crash_intake (
         project  TEXT NOT NULL,
         source   TEXT NOT NULL,
         issue_id TEXT NOT NULL,
         task     INTEGER NOT NULL,
         marker   TEXT NOT NULL,
         filed_at INTEGER NOT NULL,
         PRIMARY KEY (project, source, issue_id)
     );",
    // (#1386, decision 1452) one row per suite round of a test step that ran a fail-first phase
    // or ended red: the first phase's time, the expected time of what it did not run, and the
    // time to the first red. NULL: not applicable or not known. Additive.
    "CREATE TABLE round_phases (
         project      TEXT NOT NULL,
         task         INTEGER NOT NULL,
         suite        TEXT NOT NULL,
         round        INTEGER NOT NULL,
         phase1_ms    INTEGER,
         red_first    INTEGER NOT NULL,
         saved_ms     INTEGER,
         first_red_ms INTEGER,
         at_ms        INTEGER NOT NULL,
         PRIMARY KEY (task, suite, round)
     );",
    // (#1549) the merge base the task's last green test step ran against, so a later step can
    // tell the task's own changes from base commits folded in since. Empty: not recorded.
    // Additive.
    "ALTER TABLE task_step_greens ADD COLUMN base TEXT NOT NULL DEFAULT '';",
    // (#1494) a proposal the weekly caps refused, kept so the owner sees it and later health
    // sessions cite it instead of deriving it again; one row per duplicate group, with a count.
    "CREATE TABLE held_proposals (
         id        INTEGER PRIMARY KEY AUTOINCREMENT,
         project   TEXT NOT NULL,
         source    TEXT NOT NULL,
         from_task INTEGER,
         title     TEXT NOT NULL,
         body      TEXT NOT NULL,
         evidence  TEXT NOT NULL,
         reason    TEXT NOT NULL,
         count     INTEGER NOT NULL,
         first_at  INTEGER NOT NULL,
         last_at   INTEGER NOT NULL
     );",
    // (#1499) exit scripts that never started ('not run: out of time') were logged as flakes.
    "DELETE FROM flaky WHERE test LIKE '%(not run:%';",
    // (#1587) the phases of each test-step run, per suite: waiting for runners, fail-first, build,
    // run, rerun. `granted`/`wanted` are runner counts, NULL when not known. Additive.
    "CREATE TABLE step_phases (
         task     INTEGER NOT NULL,
         run      INTEGER NOT NULL,
         suite    TEXT NOT NULL,
         phase    TEXT NOT NULL,
         start_ms INTEGER NOT NULL,
         end_ms   INTEGER NOT NULL,
         granted  INTEGER,
         wanted   INTEGER,
         PRIMARY KEY (task, run, suite, phase, start_ms)
     );",
    // (#1568) a debt's attempts and the last one's result (`red` or `green`; empty: none yet),
    // and the owner's write-off: when, who and why (status `waived`). Additive.
    "ALTER TABLE debts ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE debts ADD COLUMN last_result TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN waived_at INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE debts ADD COLUMN waived_by TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN waive_reason TEXT NOT NULL DEFAULT '';
     CREATE TABLE batch_splits (
         batch INTEGER NOT NULL,
         round INTEGER NOT NULL,
         seq   INTEGER NOT NULL,
         tasks TEXT NOT NULL,
         red   INTEGER NOT NULL,
         why   TEXT NOT NULL,
         at    INTEGER NOT NULL
     );
     CREATE INDEX batch_splits_batch ON batch_splits(batch);",
    // Revisions of a decision card option's owner steps, made in a steps chat (task 1622).
    // Version 0 is the card's own and is not stored here. Additive.
    "CREATE TABLE owner_step_versions (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         task     INTEGER NOT NULL,
         card     TEXT NOT NULL,
         option   INTEGER NOT NULL,
         version  INTEGER NOT NULL,
         steps    TEXT NOT NULL,
         why      TEXT NOT NULL DEFAULT '',
         session  INTEGER,
         at_ms    INTEGER NOT NULL
     );
     CREATE UNIQUE INDEX owner_step_versions_key ON owner_step_versions(task, card, option, version);",
    // (#1655) what a full test left out and why, e.g. the macOS legs; empty when nothing.
    // Additive.
    "ALTER TABLE full_tests ADD COLUMN note TEXT NOT NULL DEFAULT '';",
    // The owner chat's one message model (task 1620): a kind and JSON meta beside the role.
    // Rows from before read as their role (kind '').
    "ALTER TABLE owner_messages ADD COLUMN kind TEXT NOT NULL DEFAULT '';
     ALTER TABLE owner_messages ADD COLUMN meta TEXT NOT NULL DEFAULT '';",
    // The owner chat's settings (task 1621): the model, effort and access the owner chose, the
    // newest message the current account's adapter session was told of, and the adapter sessions
    // kept for the accounts the owner switched away from. Additive.
    "ALTER TABLE owner_sessions ADD COLUMN model TEXT NOT NULL DEFAULT '';
     ALTER TABLE owner_sessions ADD COLUMN effort TEXT NOT NULL DEFAULT '';
     ALTER TABLE owner_sessions ADD COLUMN access TEXT NOT NULL DEFAULT 'read_only';
     ALTER TABLE owner_sessions ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE owner_session_accounts (
         session         INTEGER NOT NULL,
         account         TEXT NOT NULL,
         adapter_session TEXT NOT NULL,
         seen            INTEGER NOT NULL DEFAULT 0,
         PRIMARY KEY (session, account)
     );",
    // Per-task "approve protected file changes" (task 1714): the owner approved this task's
    // protected-file change in advance. Keyed by task, so it outlives restarts and retries.
    "CREATE TABLE protected_approvals (
         task INTEGER PRIMARY KEY,
         by   TEXT NOT NULL,
         at   INTEGER NOT NULL
     );",
    // Release records (#1684): one row per build of a train, a projection of the release
    // events. Lists (steps, runs, artifacts, errors) are escaped text.
    "CREATE TABLE releases (
        id INTEGER PRIMARY KEY,
        project INTEGER NOT NULL,
        train TEXT NOT NULL,
        build INTEGER NOT NULL,
        version TEXT NOT NULL,
        tag TEXT NOT NULL,
        base_sha TEXT NOT NULL,
        trigger_text TEXT NOT NULL,
        previous_build INTEGER,
        last_public INTEGER,
        landed INTEGER NOT NULL,
        incoming INTEGER NOT NULL,
        log_path TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        steps TEXT NOT NULL,
        runs TEXT NOT NULL,
        artifacts TEXT NOT NULL,
        notes TEXT NOT NULL,
        notes_edited INTEGER NOT NULL,
        outcome TEXT NOT NULL,
        errors TEXT NOT NULL,
        cancel_reason TEXT NOT NULL,
        visibility TEXT NOT NULL,
        observed TEXT NOT NULL,
        UNIQUE(project, train, build)
     );",
    // (#1974) release download snapshots: one row per asset whenever its cumulative count
    // changed, and the time each repo was last polled. Additive.
    "CREATE TABLE release_downloads (
        project TEXT NOT NULL,
        repo TEXT NOT NULL,
        release_id INTEGER NOT NULL,
        tag TEXT NOT NULL,
        published_at INTEGER NOT NULL,
        asset_id INTEGER NOT NULL,
        asset_name TEXT NOT NULL,
        count INTEGER NOT NULL,
        seen_at INTEGER NOT NULL
     );
     CREATE INDEX release_downloads_asset ON release_downloads(repo, asset_id, seen_at);
     CREATE INDEX release_downloads_project ON release_downloads(project, seen_at);
     CREATE TABLE release_downloads_polls (
        repo TEXT PRIMARY KEY,
        polled_at INTEGER NOT NULL
     );",
    // (#1646) which adapter ran an attempt and how long it took, beside the account and model
    // `usage_runs` already keeps. Empty / 0: not recorded (rows from before). Additive.
    "ALTER TABLE usage_runs ADD COLUMN adapter TEXT NOT NULL DEFAULT '';
     ALTER TABLE usage_runs ADD COLUMN duration_ms INTEGER NOT NULL DEFAULT 0;",
    // What a landing batch in its first verification needs to be reopened after a restart
    // (its task heads, the base it was built on, the integration slot it ran in).
    "CREATE TABLE batch_resume (
        batch INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        heads TEXT NOT NULL,
        base TEXT NOT NULL,
        slot INTEGER NOT NULL,
        at INTEGER NOT NULL
     );",
    // Intake candidates already announced (R1): one row per issue, kept for good, so a
    // restart does not announce them again.
    "CREATE TABLE intake_alerts (
        project TEXT NOT NULL,
        number INTEGER NOT NULL,
        alerted_at_ms INTEGER NOT NULL,
        PRIMARY KEY (project, number)
     );",
    // A command the owner should run, shown beside an alert and copied whole (s1800).
    "ALTER TABLE alerts ADD COLUMN command TEXT NOT NULL DEFAULT '';",
    // How long a run of a suite took on each host (a node's name, or `github`), and how long it
    // waited for a runner there; `hit` is a run cut off at its limit. Placement compares hosts
    // by these (#2029). Additive.
    "CREATE TABLE placement_times (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         host    TEXT NOT NULL,
         ms      INTEGER NOT NULL,
         wait_ms INTEGER NOT NULL,
         hit     INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX placement_times_key ON placement_times(project, suite, host, at_ms);",
    // What the owner decided about an open issue that is not a task (R2): `take-*` lets it in
    // when the tracker cannot be labelled, `dismiss` hides it until the tracker shows a newer edit.
    "CREATE TABLE intake_decisions (
        project TEXT NOT NULL,
        number INTEGER NOT NULL,
        decision TEXT NOT NULL,
        by TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        reason TEXT NOT NULL,
        PRIMARY KEY (project, number)
     );",
    // Release notes lines, the monitor-only list, their source and baseline, and the build the
    // notes may repeat (task 1697).
    "ALTER TABLE releases ADD COLUMN notes_lines TEXT NOT NULL DEFAULT '';
     ALTER TABLE releases ADD COLUMN since_build TEXT NOT NULL DEFAULT '';
     ALTER TABLE releases ADD COLUMN notes_source TEXT NOT NULL DEFAULT '';
     ALTER TABLE releases ADD COLUMN notes_baseline TEXT NOT NULL DEFAULT '';
     ALTER TABLE releases ADD COLUMN stale_for INTEGER;",
    // How often an issue was refined by itself (#1749), and when the last run began: the cap on
    // automatic refines survives a restart. Manual runs are not counted.
    "CREATE TABLE intake_refines (
        project TEXT NOT NULL,
        number INTEGER NOT NULL,
        auto_runs INTEGER NOT NULL,
        last_run_ms INTEGER NOT NULL,
        PRIMARY KEY (project, number)
     );",
    // The tasks an approved split made from one issue (#1750). `tracker_items.task` keeps the
    // umbrella parent; these rows are the children. Not rebuilt by event replay.
    "CREATE TABLE tracker_item_tasks (
         project TEXT NOT NULL,
         number  INTEGER NOT NULL,
         task    INTEGER NOT NULL,
         PRIMARY KEY (project, number, task)
     );",
    // What each masond takeover cost the work in flight (#2088): one row per takeover, the
    // detail a JSON body the daemon reads and writes whole.
    "CREATE TABLE takeovers (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         at_ms INTEGER NOT NULL,
         from_sha TEXT NOT NULL,
         to_sha TEXT NOT NULL,
         kind TEXT NOT NULL,
         served_ms INTEGER NOT NULL DEFAULT 0,
         body TEXT NOT NULL
     );",
    // The project a session is about when it has no task: the release-setup chat (task 1692).
    // Additive; NULL for every earlier session.
    "ALTER TABLE owner_sessions ADD COLUMN project INTEGER;",
    "ALTER TABLE findings ADD COLUMN source_keys TEXT NOT NULL DEFAULT '';",
    // The New Project wizard's brief (task 2113): one row per session, the brief and the starter
    // files as JSON the daemon reads and writes whole, and whether the agent said it is ready.
    "CREATE TABLE newproject_briefs (
         session INTEGER PRIMARY KEY,
         brief TEXT NOT NULL,
         files TEXT NOT NULL DEFAULT '[]',
         ready INTEGER NOT NULL DEFAULT 0,
         updated_ms INTEGER NOT NULL
     );",
    // The New Project wizard's setup steps (task 2115): the versions the agent proposed, and what
    // the owner did with each step, keyed by a hash of the step so a revision keeps the ticks of
    // the steps it did not change.
    "CREATE TABLE newproject_step_versions (
         session INTEGER NOT NULL,
         version INTEGER NOT NULL,
         steps TEXT NOT NULL,
         why TEXT NOT NULL DEFAULT '',
         at_ms INTEGER NOT NULL,
         PRIMARY KEY (session, version)
     );
     CREATE TABLE newproject_step_states (
         session INTEGER NOT NULL,
         step_key TEXT NOT NULL,
         state TEXT NOT NULL,
         note TEXT NOT NULL DEFAULT '',
         check_status TEXT NOT NULL DEFAULT '',
         check_text TEXT NOT NULL DEFAULT '',
         at_ms INTEGER NOT NULL,
         PRIMARY KEY (session, step_key)
     );",
    // Each CLI run of a step attempt, apart (task 2182, decision 2000): a resumed or freshly
    // continued session runs the CLI again under the same attempt key, and `usage_runs`, one
    // row per attempt, kept only the last run. A part is keyed by the run's own identity (the
    // step host's id), so a run followed again after a restart replaces only itself.
    // `usage_runs` stays, as each attempt's sum over its parts. The rows already there are
    // carried over as one part each (part ''). Additive.
    "CREATE TABLE usage_run_parts (
         attempt      TEXT NOT NULL,
         part         TEXT NOT NULL,
         task         INTEGER NOT NULL,
         project      TEXT NOT NULL,
         step         TEXT NOT NULL,
         account      TEXT NOT NULL,
         model        TEXT,
         input        INTEGER,
         output       INTEGER,
         cache_read   INTEGER,
         cache_create INTEGER,
         cost_usd     REAL,
         at           INTEGER NOT NULL,
         adapter      TEXT NOT NULL DEFAULT '',
         duration_ms  INTEGER NOT NULL DEFAULT 0,
         PRIMARY KEY (attempt, part)
     );
     INSERT INTO usage_run_parts(attempt, part, task, project, step, account, model, input, output,
         cache_read, cache_create, cost_usd, at, adapter, duration_ms)
       SELECT attempt, '', task, project, step, account, model, input, output, cache_read,
         cache_create, cost_usd, at, adapter, duration_ms FROM usage_runs;",
    // How long each scheduler wait lasted (task 2206): the "usual wait" for a resource, from
    // which a wait far past it is shown on the task's health badge. One row per ended wait.
    // Additive.
    "CREATE TABLE wait_history (
         id        INTEGER PRIMARY KEY AUTOINCREMENT,
         project   TEXT NOT NULL,
         resource  TEXT NOT NULL,
         waited_ms INTEGER NOT NULL,
         at        INTEGER NOT NULL
     );
     CREATE INDEX wait_history_resource ON wait_history(project, resource, id);",
    // Timing history for the slowdown detector (task 2268, decision 2070). `timing_samples`
    // holds one row per recorded value (a run time, a wait, a CPU share), written as the timing
    // tables are, or by the daily pass with a `src` so a value read twice is kept once; rows
    // older than 30 days are pruned. `timing_rollups` keeps one row per day, project, series and
    // key, and is never pruned. `change_log` notes changes the event log does not hold (project
    // reloads, placement-mode changes), as candidate causes. Additive.
    "CREATE TABLE timing_samples (
         id      INTEGER PRIMARY KEY AUTOINCREMENT,
         src     TEXT UNIQUE,
         at      INTEGER NOT NULL,
         project TEXT NOT NULL,
         series  TEXT NOT NULL,
         key     TEXT NOT NULL,
         value   INTEGER NOT NULL
     );
     CREATE INDEX timing_samples_at ON timing_samples(at);
     CREATE TABLE timing_rollups (
         day       INTEGER NOT NULL,
         project   TEXT NOT NULL,
         series    TEXT NOT NULL,
         key       TEXT NOT NULL,
         n         INTEGER NOT NULL,
         median_ms INTEGER NOT NULL,
         p90_ms    INTEGER NOT NULL,
         sum_ms    INTEGER NOT NULL,
         PRIMARY KEY (day, project, series, key)
     );
     CREATE TABLE change_log (
         id   INTEGER PRIMARY KEY AUTOINCREMENT,
         at   INTEGER NOT NULL,
         kind TEXT NOT NULL,
         what TEXT NOT NULL
     );",
    // A debt's red streak (#2359): the failing tests of its last red run, how many red runs in a
    // row failed on exactly those, and when the stuck notice was raised (0: not).
    "ALTER TABLE debts ADD COLUMN red_tests TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN red_streak INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE debts ADD COLUMN stuck_at INTEGER NOT NULL DEFAULT 0;",
    // The event kinds ever appended (#2376), newline-separated, so a loader can tell whether a
    // runtime can read this database without opening it. Filled once from the log here; `persist`
    // adds a kind when it is new.
    "INSERT OR REPLACE INTO meta(key, value)
         SELECT 'kinds', COALESCE(group_concat(kind, char(10)), '')
         FROM (SELECT DISTINCT kind FROM events ORDER BY kind);",
    // The known-red ledger keeps how a base-red test failed (`first_error`, normalised by the
    // caller), the project it was seen in (empty on older entries) and a real expiry (#2387): base entries used to expire never (`i64::MAX`). The
    // ones already there get 14 days from this migration. Additive.
    "ALTER TABLE quarantine ADD COLUMN first_error TEXT NOT NULL DEFAULT '';
     ALTER TABLE quarantine ADD COLUMN project TEXT NOT NULL DEFAULT '';
     UPDATE quarantine SET expires_at = CAST(strftime('%s','now') AS INTEGER) * 1000 + 1209600000
         WHERE source = 'base' AND expires_at = 9223372036854775807;",
    // A standing approval (#2496): the owner allows protected-file changes in a project for a
    // while. One row per project; `expires_at` is null until the owner turns it off.
    "CREATE TABLE standing_approvals (
         project    INTEGER PRIMARY KEY,
         by         TEXT NOT NULL,
         at         INTEGER NOT NULL,
         expires_at INTEGER
     );",
    // A deferred answer to a failed task's diagnosis card (#2518): the owner picked `option` of
    // the card with hash `hash` and asked for it to be carried out when `blocker` lands. `status`
    // is `waiting`, or `ended` when the wait ran out (`why` says how) and the card stays for the
    // owner. Additive.
    "CREATE TABLE deferred_answers (
         task      INTEGER NOT NULL PRIMARY KEY,
         blocker   INTEGER NOT NULL,
         option    INTEGER NOT NULL,
         hash      TEXT NOT NULL,
         diagnosis INTEGER NOT NULL,
         who       TEXT NOT NULL,
         context   TEXT NOT NULL DEFAULT '',
         status    TEXT NOT NULL DEFAULT 'waiting',
         why       TEXT NOT NULL DEFAULT '',
         at_ms     INTEGER NOT NULL
     );",
    // A self-change hold names the commit it was judged at (#2381): an approval is for one head
    // and one diff. Rows from before are empty and match no head. Additive.
    "ALTER TABLE self_holds ADD COLUMN head TEXT NOT NULL DEFAULT '';",
    // The owner's lift of the nightly-red admission hold (#2425): one row per project, always
    // with an expiry. Additive.
    "CREATE TABLE nightly_lifts (
         project    INTEGER PRIMARY KEY,
         by         TEXT NOT NULL,
         reason     TEXT NOT NULL,
         at         INTEGER NOT NULL,
         expires_at INTEGER NOT NULL
     );",
    // (#2616) What a batch reopened after a restart needs beyond its heads: the CI ref, commit,
    // floor and run it waited on (so a finished or running run of the same commit is reused),
    // and the members it held back (deferred to the next batch, or sent back) with the files and
    // mates, so the reopened batch can say so. Additive.
    "CREATE TABLE batch_ci (
        batch INTEGER NOT NULL,
        sha TEXT NOT NULL,
        ref_name TEXT NOT NULL,
        floor INTEGER NOT NULL,
        run TEXT NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (batch, sha)
     );
     CREATE TABLE batch_held_back (
        batch INTEGER NOT NULL,
        task INTEGER NOT NULL,
        kind TEXT NOT NULL,
        files TEXT NOT NULL,
        mates TEXT NOT NULL,
        PRIMARY KEY (batch, task)
     );",
    // (#2744) What a diagnosis wait does when the task it waits for lands: the option's retry or
    // explore, as JSON. NULL keeps the plain retry. Additive.
    "ALTER TABLE diagnosis_waits ADD COLUMN then_json TEXT;",
    // The project a flake was seen in, so a per-project digest does not count another
    // project's flakes. NULL on older rows (they are matched by the task's project).
    "ALTER TABLE flaky ADD COLUMN project TEXT;",
    // (#2390) A flake seen on the change's own test: recorded, but it never counts toward an
    // automatic quarantine. Additive.
    "ALTER TABLE flaky ADD COLUMN own INTEGER NOT NULL DEFAULT 0;",
    // World snapshots (task 2402): a cache of a replay, keyed by the sequence number it
    // includes and the hash of the reducer sources that made it. Never the truth.
    "CREATE TABLE world_snapshots (
        seq INTEGER NOT NULL,
        reducer_hash TEXT NOT NULL,
        body BLOB NOT NULL,
        PRIMARY KEY (seq, reducer_hash)
    );",
    // The owner's reason for starting a release build though CI was not green (#2548), kept so a
    // retry can reuse it. Additive.
    "ALTER TABLE releases ADD COLUMN ci_override TEXT NOT NULL DEFAULT '';",
    "CREATE TABLE batch_red_tests (
        batch INTEGER NOT NULL,
        suite TEXT NOT NULL,
        name TEXT NOT NULL,
        detail TEXT NOT NULL,
        PRIMARY KEY (batch, suite, name)
     );",
    // Force binds to the head the owner saw and ends at `expires_at` (#2391); rows from before
    // have neither and never count as forced.
    "ALTER TABLE landing_flags ADD COLUMN head TEXT;
     ALTER TABLE landing_flags ADD COLUMN expires_at INTEGER;",
    // (#2811) The owner's testing pause: one row per pause, with its set of tasks (comma
    // separated ids), its scope, its expiry and how it ended. Additive.
    "CREATE TABLE testing_pauses (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        project    INTEGER NOT NULL,
        started_by TEXT NOT NULL,
        reason     TEXT NOT NULL,
        started_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        scope      TEXT NOT NULL,
        set_kind   TEXT NOT NULL,
        tasks      TEXT NOT NULL DEFAULT '',
        ended_at   INTEGER,
        end_reason TEXT NOT NULL DEFAULT ''
     );",
    // (#2822) Predicted merge conflicts of waiting tasks: a trial merge of two heads (or of one
    // head and the base tip, head_b = 'base'), keyed by the heads and the base tip it was tried
    // against. files: the conflicted paths no known resolver handles, newline-separated.
    "CREATE TABLE conflict_predictions (
        head_a TEXT NOT NULL,
        head_b TEXT NOT NULL,
        base_tip TEXT NOT NULL,
        files TEXT NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (head_a, head_b, base_tip)
     );",
    // The canonical landing steps a batch passes through, one row per entry (#2657). `left_at`
    // and `outcome` stay NULL while the step is open. Additive; `batch_phases` is unchanged.
    "CREATE TABLE batch_steps (
         batch      INTEGER NOT NULL,
         step       TEXT NOT NULL,
         round      INTEGER NOT NULL DEFAULT 0,
         entered_at INTEGER NOT NULL,
         left_at    INTEGER,
         outcome    TEXT NOT NULL DEFAULT ''
     );
     CREATE INDEX batch_steps_batch ON batch_steps(batch);",
    // (#2812) The batch size landing forms at while the pause is on (default 32). Additive.
    "ALTER TABLE testing_pauses ADD COLUMN batch_size INTEGER NOT NULL DEFAULT 32;",
    // (#2903) Which host measured each test time: `github`, a node's id or `local`; rows from
    // before this stay '' (unknown). Additive.
    "ALTER TABLE test_times ADD COLUMN host TEXT NOT NULL DEFAULT '';
     CREATE INDEX test_times_host_key ON test_times(project, suite, test, host, at_ms);",
    // (#3010) How many tests a recorded run picked (0: the whole suite or not known), so a
    // run time is only compared with runs of the same size; and each batch's first green
    // estimate of its finish, kept next to the actual finish. Additive.
    "ALTER TABLE placement_times ADD COLUMN picked INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE batch_eta (
         batch     INTEGER PRIMARY KEY,
         at_ms     INTEGER NOT NULL,
         finish_ms INTEGER NOT NULL
     );",
    // (#3021) Whether a batch went red in its first verification round, so the batch size can
    // follow the recent red rate across restarts. Additive.
    "ALTER TABLE batches ADD COLUMN went_red INTEGER NOT NULL DEFAULT 0;",
    // (#3012) What `verify = "after"` keeps across a restart: the hold a red post-land run put on
    // admitting new tasks (one row per project), and the landings still waiting for a post-land
    // run (a row leaves when its run has finished). Additive.
    "CREATE TABLE postland_holds (
         project TEXT PRIMARY KEY,
         reason  TEXT NOT NULL,
         fix     INTEGER
     );
     CREATE TABLE postland_pending (
         project TEXT NOT NULL,
         batch   INTEGER NOT NULL,
         commit_sha TEXT NOT NULL,
         PRIMARY KEY (project, batch)
     );",
    // (#2871) What each test of a daemon-run snapshot run did, per tree, suite definition and
    // host kind: passed names, names seen red on the tree (any host), and the total a run
    // that finished every shard executed. Additive.
    "CREATE TABLE test_greens (
         project   TEXT NOT NULL,
         def_hash  TEXT NOT NULL,
         tree      TEXT NOT NULL,
         host_kind TEXT NOT NULL,
         test      TEXT NOT NULL,
         task      INTEGER NOT NULL DEFAULT 0,
         at_ms     INTEGER NOT NULL,
         PRIMARY KEY (project, def_hash, tree, host_kind, test)
     );
     CREATE INDEX test_greens_at ON test_greens(at_ms);
     CREATE TABLE test_reds (
         project  TEXT NOT NULL,
         def_hash TEXT NOT NULL,
         tree     TEXT NOT NULL,
         test     TEXT NOT NULL,
         at_ms    INTEGER NOT NULL,
         PRIMARY KEY (project, def_hash, tree, test)
     );
     CREATE INDEX test_reds_at ON test_reds(at_ms);
     CREATE TABLE test_green_runs (
         project   TEXT NOT NULL,
         def_hash  TEXT NOT NULL,
         tree      TEXT NOT NULL,
         host_kind TEXT NOT NULL,
         executed  INTEGER NOT NULL,
         run       TEXT NOT NULL DEFAULT '',
         at_ms     INTEGER NOT NULL,
         PRIMARY KEY (project, def_hash, tree, host_kind)
     );
     CREATE INDEX test_green_runs_at ON test_green_runs(at_ms);",
    // What a debt owes (#3125, throughput plan D2): the pick the skipped step or suite would have
    // run (one `suite:`, `exit:` or `test:` line each), and the task's head commit at the skip.
    // Empty on an older debt, which owes its scope.
    "ALTER TABLE debts ADD COLUMN owed TEXT NOT NULL DEFAULT '';
     ALTER TABLE debts ADD COLUMN head TEXT NOT NULL DEFAULT '';",
    // (#3144) The load when a run started: GitHub runner units in use and the jobs the host held,
    // so run time can be fitted against concurrency. Rows from before this say 0. Additive.
    "ALTER TABLE placement_times ADD COLUMN load_gha INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE placement_times ADD COLUMN load_jobs INTEGER NOT NULL DEFAULT 0;",
    // (#3800) The reruns of jobs that never got a runner that a batch's CI wait has made, and
    // the run attempts it asked to rerun (`run:attempt,...`). Additive.
    "ALTER TABLE batch_ci ADD COLUMN reruns INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE batch_ci ADD COLUMN asked TEXT NOT NULL DEFAULT '';",
    // (#3878) How each post-land run ended: its batches (ids, comma separated; empty for an
    // outside push), the tip, the kind of run and the outcome with its reason. Additive.
    "CREATE TABLE postland_runs (
         project TEXT NOT NULL,
         batches TEXT NOT NULL,
         tip     TEXT NOT NULL,
         kind    TEXT NOT NULL,
         outcome TEXT NOT NULL,
         detail  TEXT NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX postland_runs_at ON postland_runs(at_ms);",
    // (#3877) How runs of a suite ended on each host, so placement can leave out a host whose
    // first runs are red: `outcome` 0 green, 1 red then passed on rerun, 2 red; `first` 0 for a
    // rerun, bisect half or base run (only their greens are kept). Additive.
    "CREATE TABLE first_runs (
         project TEXT NOT NULL,
         suite   TEXT NOT NULL,
         host    TEXT NOT NULL,
         outcome INTEGER NOT NULL,
         first   INTEGER NOT NULL,
         at_ms   INTEGER NOT NULL
     );
     CREATE INDEX first_runs_key ON first_runs(project, suite, host, at_ms);",
    // (#3977) What a post-land hold saw red, one `suite<TAB>test` line each (an empty test: the
    // suite did not build). Empty on a hold from before this step. Additive.
    "ALTER TABLE postland_holds ADD COLUMN red TEXT NOT NULL DEFAULT '';",
    // The workflow files a person approved for a task (decision 2019, amended 2026-12-25): one
    // `mode blob path` line each (`D path` for a deletion), as the branch changed them then.
    "CREATE TABLE workflow_approvals (
         task    INTEGER PRIMARY KEY,
         content TEXT NOT NULL,
         by      TEXT NOT NULL,
         at      INTEGER NOT NULL
     );",
    // (#3976) `test_greens` stored compactly: each key (project, definition hash, tree, host
    // kind) and each test name once, with integer ids, and the greens as ids in a WITHOUT ROWID
    // table. `last_ms` is the newest `at_ms` of the greens that name an id, so an id older than
    // the retention has no green left. The live rows are copied over (`NOT INDEXED`: one
    // sequential read of the old table instead of a lookup per row); the old table is dropped.
    "ALTER TABLE test_greens RENAME TO test_greens_old;
     DROP INDEX test_greens_at;
     CREATE TABLE test_green_keys (
         id        INTEGER PRIMARY KEY,
         project   TEXT NOT NULL,
         def_hash  TEXT NOT NULL,
         tree      TEXT NOT NULL,
         host_kind TEXT NOT NULL,
         last_ms   INTEGER NOT NULL,
         UNIQUE (project, def_hash, tree, host_kind)
     );
     CREATE TABLE test_green_names (
         id      INTEGER PRIMARY KEY,
         name    TEXT NOT NULL UNIQUE,
         last_ms INTEGER NOT NULL
     );
     CREATE TABLE test_greens (
         key_id  INTEGER NOT NULL,
         name_id INTEGER NOT NULL,
         task    INTEGER NOT NULL DEFAULT 0,
         at_ms   INTEGER NOT NULL,
         PRIMARY KEY (key_id, name_id)
     ) WITHOUT ROWID;
     INSERT INTO test_green_keys (project, def_hash, tree, host_kind, last_ms)
         SELECT project, def_hash, tree, host_kind, MAX(at_ms) FROM test_greens_old NOT INDEXED
         GROUP BY project, def_hash, tree, host_kind;
     INSERT INTO test_green_names (name, last_ms)
         SELECT test, MAX(at_ms) FROM test_greens_old NOT INDEXED GROUP BY test;
     INSERT INTO test_greens (key_id, name_id, task, at_ms)
         SELECT k.id, n.id, o.task, o.at_ms FROM test_greens_old o NOT INDEXED
         CROSS JOIN test_green_keys k ON k.project = o.project AND k.def_hash = o.def_hash
             AND k.tree = o.tree AND k.host_kind = o.host_kind
         CROSS JOIN test_green_names n ON n.name = o.test;
     CREATE INDEX test_greens_at ON test_greens(at_ms);
     DROP TABLE test_greens_old;",
    // (#3852) every task that reported a held proposal (space-separated), and the proposed task
    // it was filed as once enough had. Additive.
    "ALTER TABLE held_proposals ADD COLUMN reporters TEXT NOT NULL DEFAULT '';
     ALTER TABLE held_proposals ADD COLUMN filed_task INTEGER;",
    // Test groups (docs/test-groups.md): the group each measured test is in, and the borders
    // the tests of a project were last sorted by. `grp` empty and `mean_ms` NULL: the test ran
    // and recorded no time (unmeasured). Additive.
    "CREATE TABLE test_group (
         project  TEXT NOT NULL,
         suite    TEXT NOT NULL,
         test     TEXT NOT NULL,
         grp      TEXT NOT NULL,
         mean_ms  REAL,
         since_ms INTEGER NOT NULL,
         seen_ms  INTEGER NOT NULL,
         PRIMARY KEY (project, suite, test)
     );
     CREATE TABLE test_group_borders (
         project TEXT PRIMARY KEY,
         borders TEXT NOT NULL
     );",
    // (#3993) How many post-land runs of a landing gave no result. Additive.
    "ALTER TABLE postland_pending ADD COLUMN tries INTEGER NOT NULL DEFAULT 0;",
    // (#3750) The rolling full test: per test and exit script and system the last develop commit
    // it passed on, the last red, when a slice last asked for it and its measured time (times
    // of 0: never); and the commits found fully tested. Additive.
    "CREATE TABLE test_history (
        project  TEXT NOT NULL,
        grp      TEXT NOT NULL,
        test     TEXT NOT NULL,
        system   TEXT NOT NULL,
        pass_sha TEXT NOT NULL DEFAULT '',
        pass_ms  INTEGER NOT NULL DEFAULT 0,
        red_sha  TEXT NOT NULL DEFAULT '',
        red_ms   INTEGER NOT NULL DEFAULT 0,
        tried_ms INTEGER NOT NULL DEFAULT 0,
        took_ms  INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (project, grp, test, system)
     );
     CREATE TABLE rolling_tested (
        project TEXT NOT NULL,
        sha     TEXT NOT NULL,
        at_ms   INTEGER NOT NULL,
        PRIMARY KEY (project, sha)
     );",
    // (#4318) One verdict per project and base commit (green, red, untested) with its parts, and
    // whether a check of the commit is going, so a restart finishes it. Additive.
    "CREATE TABLE base_verdict (
        project  TEXT NOT NULL,
        sha      TEXT NOT NULL,
        state    TEXT NOT NULL,
        body     TEXT NOT NULL,
        checking INTEGER NOT NULL DEFAULT 0,
        at_ms    INTEGER NOT NULL,
        PRIMARY KEY (project, sha)
     );",
    // (#4344) When a post-land hold began, in ms, so that its time limit counts across restarts;
    // 0: from before this, set when the daemon next starts. Additive.
    "ALTER TABLE postland_holds ADD COLUMN since INTEGER NOT NULL DEFAULT 0;",
    // (#4462) A post-land run of a range that was green or red and ran every suite the range
    // picked: it counts as the verdict of its landings. Additive.
    "ALTER TABLE postland_runs ADD COLUMN complete INTEGER NOT NULL DEFAULT 0;",
    // (#4448) A flake at the base: a red test that passed when run alone. `base_commit` is set
    // and `task` is 0; `base_output` is what the failing run printed. Additive.
    "ALTER TABLE flaky ADD COLUMN base_commit TEXT;
     ALTER TABLE flaky ADD COLUMN base_output TEXT;",
    // (#4841) Why a quarantined test flaked, as its fix task's commit named it. Additive.
    "ALTER TABLE quarantine ADD COLUMN cause TEXT NOT NULL DEFAULT '';",
    // (#5060) What the owner told a project once, and the tasks whose question joins another
    // task's open card. Additive.
    "CREATE TABLE project_facts(id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL,
         text TEXT NOT NULL, answer TEXT NOT NULL, question TEXT NOT NULL, qkey TEXT NOT NULL,
         who TEXT NOT NULL, at_ms INTEGER NOT NULL);
     CREATE TABLE question_joins(task INTEGER PRIMARY KEY, hash TEXT NOT NULL,
         primary_task INTEGER NOT NULL, primary_hash TEXT NOT NULL, at_ms INTEGER NOT NULL);",
    // (#5055) Which landed change each fix task repairs. `cause_id` is a batch or task number,
    // or a commit. Additive.
    "CREATE TABLE fix_causes(
        fix_task   INTEGER NOT NULL,
        project    TEXT NOT NULL,
        cause_kind TEXT NOT NULL CHECK (cause_kind IN ('batch','task','commit')),
        cause_id   TEXT NOT NULL,
        how        TEXT NOT NULL CHECK (how IN ('revert','blame','bisect','first_bad','diagnosis')),
        at_ms      INTEGER NOT NULL,
        PRIMARY KEY (fix_task, cause_kind, cause_id, how)
     );
     CREATE INDEX fix_causes_by_cause ON fix_causes(cause_kind, cause_id);",
];

pub const SCHEMA_VERSION: u32 = STEPS.len() as u32;

/// The index of the first step whose text contains `text`: the version a database has just
/// before that step runs. For tests that build a database from before one step, wherever later
/// steps are appended.
pub fn step_containing(text: &str) -> Option<u32> {
    STEPS
        .iter()
        .position(|s| s.contains(text))
        .map(|i| i as u32)
}

/// FNV-1a 64-bit hash of every step's text, in order: what `crates/store/migrations.lock`
/// records, so a test can tell an edited, reordered or mid-list step from an appended one.
pub fn step_fingerprints() -> Vec<String> {
    STEPS
        .iter()
        .map(|s| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in s.bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            format!("{h:016x}")
        })
        .collect()
}

pub fn version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Bring the database up to `target` (at most [`SCHEMA_VERSION`]), one
/// transaction per step. Exposed so tests can build old-version databases.
pub fn migrate_to(conn: &mut Connection, target: u32) -> rusqlite::Result<()> {
    migrate_steps(conn, STEPS, target)
}

/// Run `steps[version..target]` in ONE transaction and set `user_version` once at the end: a
/// failing step rolls the database back to where it was (#2405). The error names the step.
pub fn migrate_steps(conn: &mut Connection, steps: &[&str], target: u32) -> rusqlite::Result<()> {
    let target = target.min(steps.len() as u32);
    let v = version(conn)?;
    if v >= target {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for k in v..target {
        tx.execute_batch(steps[k as usize]).map_err(|e| {
            rusqlite::Error::ToSqlConversionFailure(
                format!("migration step {k} failed: {e}").into(),
            )
        })?;
    }
    tx.pragma_update(None, "user_version", target)?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_transaction_safe() {
        for (i, s) in STEPS.iter().enumerate() {
            let up = s.to_uppercase();
            assert!(!up.contains("PRAGMA"), "step {i} uses PRAGMA");
            assert!(!up.contains("VACUUM"), "step {i} uses VACUUM");
            // BEGIN is allowed only inside trigger bodies.
            let begins = up.matches("BEGIN").count();
            let triggers = up.matches("CREATE TRIGGER").count();
            assert!(begins <= triggers, "step {i} has a BEGIN outside a trigger");
            assert!(!up.contains("COMMIT;"), "step {i} commits");
        }
    }

    #[test]
    fn failing_step_rolls_everything_back() {
        let mut c = Connection::open_in_memory().unwrap();
        let steps = [
            "CREATE TABLE a(x);",
            "CREATE TABLE b(x);",
            "CREATE TABLE a(y);",
        ];
        let err = migrate_steps(&mut c, &steps, 3).unwrap_err().to_string();
        assert!(err.contains("step 2"), "{err}");
        assert_eq!(version(&c).unwrap(), 0);
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}
