// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner's chat sessions with an agent and their messages (migration 36, s364).

use crate::{Store, StoreError};
use rusqlite::{params, Row};

/// One session. `task` is `None` for a session about no task (kind other than `task`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerSessionRow {
    pub id: u64,
    pub task: Option<u64>,
    pub kind: String,
    pub account: String,
    /// The provider's session id, once a turn has told it ("" before the first).
    pub adapter_session: String,
    pub opened_by: String,
    pub opened_ms: u64,
    pub last_ms: u64,
    pub turns: u32,
    /// `open`, `working`, `ended`, or handed off to an app ([`OwnerSessionRow::handoff`]).
    pub state: String,
    pub ended_ms: u64,
    /// The model the owner chose ("": the account's own default).
    pub model: String,
    /// The effort level the owner chose ("": the adapter's default).
    pub effort: String,
    /// `read_only` (the default) or `write`.
    pub access: String,
    /// The newest message id the current account's adapter session has been told of (task 1621).
    pub seen: u64,
    /// The project a session belongs to when it is about a project and not a task (a
    /// `release-setup` session, task 1692); `None` otherwise.
    pub project: Option<u64>,
}

/// The state values of a session handed to a provider's app (task 4274): the value names the app,
/// and the row's `last_ms` is when it was handed off.
const HANDED_OFF: &[(&str, &str)] = &[("in_claude", "Claude"), ("in_codex", "Codex")];

impl OwnerSessionRow {
    /// The app the session is open in and since when, while it is handed off.
    pub fn handoff(&self) -> Option<(&'static str, u64)> {
        HANDED_OFF
            .iter()
            .find(|(state, _)| *state == self.state)
            .map(|(_, app)| (*app, self.last_ms))
    }
}

/// What a session's other accounts left behind when the owner switched away from them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSession {
    pub account: String,
    pub adapter_session: String,
    pub seen: u64,
}

/// One message of a session: `owner`, `agent` or `tool` (a one-line summary).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerMessageRow {
    pub id: u64,
    pub session: u64,
    pub role: String,
    pub text: String,
    pub at_ms: u64,
    /// `owner`, `agent`, `tool`, `edit`, `plan`, `status` or `notice`. A row stored before kinds
    /// existed reads as its role.
    pub kind: String,
    /// The kind's own fields, as JSON text ("" when it has none).
    pub meta: String,
}

const COLS: &str = "id, task, kind, account, adapter_session, opened_by, opened_ms, last_ms, \
                    turns, state, ended_ms, model, effort, access, seen, project";

fn session_of(r: &Row) -> rusqlite::Result<OwnerSessionRow> {
    Ok(OwnerSessionRow {
        id: r.get::<_, i64>(0)? as u64,
        task: r.get::<_, Option<i64>>(1)?.map(|t| t as u64),
        kind: r.get(2)?,
        account: r.get(3)?,
        adapter_session: r.get(4)?,
        opened_by: r.get(5)?,
        opened_ms: r.get::<_, i64>(6)? as u64,
        last_ms: r.get::<_, i64>(7)? as u64,
        turns: r.get::<_, i64>(8)? as u32,
        state: r.get(9)?,
        ended_ms: r.get::<_, i64>(10)? as u64,
        model: r.get(11)?,
        effort: r.get(12)?,
        access: r.get(13)?,
        seen: r.get::<_, i64>(14)? as u64,
        project: r.get::<_, Option<i64>>(15)?.map(|p| p as u64),
    })
}

impl Store {
    /// A new open session. Returns its id.
    pub fn add_owner_session(
        &self,
        task: Option<u64>,
        kind: &str,
        account: &str,
        opened_by: &str,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (k, a, o) = (kind.to_string(), account.to_string(), opened_by.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO owner_sessions(task, kind, account, opened_by, opened_ms, last_ms, state) \
                 VALUES (?1,?2,?3,?4,?5,?5,'open')",
                params![task.map(|t| t as i64), k, a, o, now_ms as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// A new open session about a project (no task). Returns its id.
    pub fn add_owner_session_for_project(
        &self,
        project: u64,
        kind: &str,
        account: &str,
        opened_by: &str,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (k, a, o) = (kind.to_string(), account.to_string(), opened_by.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO owner_sessions(task, project, kind, account, opened_by, opened_ms, last_ms, state) \
                 VALUES (NULL,?1,?2,?3,?4,?5,?5,'open')",
                params![project as i64, k, a, o, now_ms as i64],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    pub fn owner_session(&self, id: u64) -> Result<Option<OwnerSessionRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM owner_sessions WHERE id = ?1"))?;
            let mut rows = st.query_map(params![id as i64], session_of)?;
            rows.next().transpose()
        })
    }

    /// Every session that has not ended, oldest first.
    pub fn open_owner_sessions(&self) -> Result<Vec<OwnerSessionRow>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {COLS} FROM owner_sessions WHERE state != 'ended' ORDER BY id"
            ))?;
            let rows = st.query_map([], session_of)?;
            rows.collect()
        })
    }

    /// Every session, ended ones too, newest first; only a task's when `task` is given.
    pub fn all_owner_sessions(
        &self,
        task: Option<u64>,
    ) -> Result<Vec<OwnerSessionRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(&format!(
                "SELECT {COLS} FROM owner_sessions WHERE (?1 IS NULL OR task = ?1) ORDER BY id DESC"
            ))?;
            let rows = st.query_map(params![task.map(|t| t as i64)], session_of)?;
            rows.collect()
        })
    }

    /// Change what the next turns use. `adapter_session` and `seen` are the current account's
    /// (the caller stashes the old account's first). Counts as no activity.
    #[allow(clippy::too_many_arguments)]
    pub fn set_owner_session_settings(
        &self,
        id: u64,
        account: &str,
        model: &str,
        effort: &str,
        access: &str,
        adapter_session: &str,
        seen: u64,
    ) -> Result<(), StoreError> {
        let (a, m, e, x, s) = (
            account.to_string(),
            model.to_string(),
            effort.to_string(),
            access.to_string(),
            adapter_session.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET account = ?2, model = ?3, effort = ?4, access = ?5, \
                 adapter_session = ?6, seen = ?7 WHERE id = ?1",
                params![id as i64, a, m, e, x, s, seen as i64],
            )
            .map(|_| ())
        })
    }

    /// Keep an account's adapter session while another account is in use.
    pub fn stash_account_session(
        &self,
        session: u64,
        account: &str,
        adapter_session: &str,
        seen: u64,
    ) -> Result<(), StoreError> {
        let (a, s) = (account.to_string(), adapter_session.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO owner_session_accounts(session, account, adapter_session, seen) \
                 VALUES (?1,?2,?3,?4) ON CONFLICT(session, account) DO UPDATE SET \
                 adapter_session = ?3, seen = ?4",
                params![session as i64, a, s, seen as i64],
            )
            .map(|_| ())
        })
    }

    /// The adapter session kept for an account, if any.
    pub fn stashed_account_session(
        &self,
        session: u64,
        account: &str,
    ) -> Result<Option<AccountSession>, StoreError> {
        let a = account.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT account, adapter_session, seen FROM owner_session_accounts \
                 WHERE session = ?1 AND account = ?2",
            )?;
            let mut rows = st.query_map(params![session as i64, a], |r| {
                Ok(AccountSession {
                    account: r.get(0)?,
                    adapter_session: r.get(1)?,
                    seen: r.get::<_, i64>(2)? as u64,
                })
            })?;
            rows.next().transpose()
        })
    }

    /// An ended session is open again (its idle clock restarts).
    pub fn reopen_owner_session(&self, id: u64, now_ms: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET state = 'open', ended_ms = 0, last_ms = ?2 \
                 WHERE id = ?1 AND state = 'ended'",
                params![id as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Mark a session `open`, unless it already ended: a session ended by its owner
    /// timeout stays ended when the thread that ran its verdict finishes late.
    pub fn keep_owner_session_open(&self, id: u64, now_ms: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET state = 'open', last_ms = ?2 \
                 WHERE id = ?1 AND state NOT IN ('ended', 'in_claude', 'in_codex')",
                params![id as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Mark an open (or already handed off) session as open in `provider`'s app since `now_ms`.
    /// `false`: it is replying, ended or gone, or `provider` has no app.
    pub fn hand_off_owner_session(
        &self,
        id: u64,
        provider: &str,
        now_ms: u64,
    ) -> Result<bool, StoreError> {
        let state = format!("in_{provider}");
        if !HANDED_OFF.iter().any(|(s, _)| *s == state) {
            return Ok(false);
        }
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET state = ?2, last_ms = ?3 \
                 WHERE id = ?1 AND state IN ('open', 'in_claude', 'in_codex')",
                params![id as i64, state, now_ms as i64],
            )
            .map(|n| n > 0)
        })
    }

    /// Set the state. Ending records when; any other state counts as activity.
    pub fn set_owner_session_state(
        &self,
        id: u64,
        state: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let s = state.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET state = ?2, \
                 ended_ms = CASE WHEN ?2 = 'ended' THEN ?3 ELSE ended_ms END, \
                 last_ms = CASE WHEN ?2 = 'ended' THEN last_ms ELSE ?3 END WHERE id = ?1",
                params![id as i64, s, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// A turn ended: the provider's session id (if it said one), one more turn, the time. A
    /// session that was `working` is `open` again; one that was ended stays ended.
    pub fn finish_owner_turn(
        &self,
        id: u64,
        adapter_session: Option<&str>,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let a = adapter_session.map(String::from);
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET turns = turns + 1, last_ms = ?3, \
                 adapter_session = COALESCE(?2, adapter_session), \
                 seen = CASE WHEN COALESCE(?2, adapter_session) != '' THEN \
                     (SELECT COALESCE(MAX(id), 0) FROM owner_messages WHERE session = ?1) \
                     ELSE seen END, \
                 state = CASE WHEN state = 'working' THEN 'open' ELSE state END WHERE id = ?1",
                params![id as i64, a, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    /// Append a message. Returns its id.
    pub fn add_owner_message(
        &self,
        session: u64,
        role: &str,
        text: &str,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        self.add_owner_message_kind(session, role, "", text, "", now_ms)
    }

    /// Append a message of a kind, with its meta (JSON text). Returns its id.
    pub fn add_owner_message_kind(
        &self,
        session: u64,
        role: &str,
        kind: &str,
        text: &str,
        meta: &str,
        now_ms: u64,
    ) -> Result<u64, StoreError> {
        let (r, k, t, m) = (
            role.to_string(),
            kind.to_string(),
            mason_core::redact::secrets(text).0,
            meta.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO owner_messages(session, role, text, at_ms, kind, meta) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![session as i64, r, t, now_ms as i64, k, m],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// Replace a message's text and meta (a plan or a status row, updated in its turn).
    pub fn update_owner_message(&self, id: u64, text: &str, meta: &str) -> Result<(), StoreError> {
        let (t, m) = (mason_core::redact::secrets(text).0, meta.to_string());
        self.write(move |c| {
            c.execute(
                "UPDATE owner_messages SET text = ?2, meta = ?3 WHERE id = ?1",
                params![id as i64, t, m],
            )
            .map(|_| ())
        })
    }

    /// A session's messages after message id `after` (0: all), in order.
    pub fn owner_messages(
        &self,
        session: u64,
        after: u64,
    ) -> Result<Vec<OwnerMessageRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, session, role, text, at_ms, kind, meta FROM owner_messages \
                 WHERE session = ?1 AND id > ?2 ORDER BY id",
            )?;
            let rows = st.query_map(params![session as i64, after as i64], |r| {
                let role: String = r.get(2)?;
                let kind: String = r.get(5)?;
                Ok(OwnerMessageRow {
                    id: r.get::<_, i64>(0)? as u64,
                    session: r.get::<_, i64>(1)? as u64,
                    kind: if kind.is_empty() { role.clone() } else { kind },
                    role,
                    text: r.get(3)?,
                    at_ms: r.get::<_, i64>(4)? as u64,
                    meta: r.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    /// After a restart: every session that was `working` goes back to `open`, with a note in its
    /// transcript that the reply was interrupted. Returns the ids.
    pub fn interrupt_owner_sessions(&self, now_ms: u64) -> Result<Vec<u64>, StoreError> {
        self.write(move |c| {
            let ids: Vec<i64> = {
                let mut st = c.prepare("SELECT id FROM owner_sessions WHERE state = 'working'")?;
                let rows = st.query_map([], |r| r.get(0))?;
                rows.collect::<Result<_, _>>()?
            };
            for id in &ids {
                c.execute(
                    "INSERT INTO owner_messages(session, role, text, at_ms, kind, meta) \
                     VALUES (?1,'tool',?2,?3,'notice','{\"what\":\"interrupted\"}')",
                    params![
                        id,
                        "the reply was interrupted by a restart; send again",
                        now_ms as i64
                    ],
                )?;
                c.execute(
                    "UPDATE owner_sessions SET state = 'open', last_ms = ?2 WHERE id = ?1",
                    params![id, now_ms as i64],
                )?;
            }
            Ok(ids.into_iter().map(|i| i as u64).collect())
        })
    }
}
