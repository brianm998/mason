// SPDX-License-Identifier: GPL-3.0-or-later

//! The New Project wizard's brief (task 2113): one row per session. The brief and the starter
//! files are JSON the daemon reads and writes whole.

use crate::{Store, StoreError};
use rusqlite::params;

/// One version of a session's setup steps (task 2115).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepsRow {
    pub version: u32,
    /// The steps as a JSON array.
    pub steps: String,
    pub why: String,
    pub at_ms: u64,
}

/// What the owner did with one step, and what its check said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepStateRow {
    pub key: String,
    /// `done`, `skipped` or `changed`.
    pub state: String,
    pub note: String,
    /// `ok`, `failed`, `unknown`, or empty when the step has no check or was not checked.
    pub check_status: String,
    pub check_text: String,
    pub at_ms: u64,
}

/// What a New Project session has recorded so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefRow {
    pub session: u64,
    /// The brief as a JSON object.
    pub brief: String,
    /// The starter files as a JSON array of `{path, reason}`.
    pub files: String,
    /// The agent called `ready_to_create` and nothing changed since.
    pub ready: bool,
    pub updated_ms: u64,
}

impl Store {
    /// Store a session's brief, files and readiness, replacing what was there.
    pub fn put_newproject_brief(
        &self,
        session: u64,
        brief: &str,
        files: &str,
        ready: bool,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let (b, f) = (brief.to_string(), files.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO newproject_briefs(session, brief, files, ready, updated_ms) \
                 VALUES (?1,?2,?3,?4,?5) ON CONFLICT(session) DO UPDATE SET brief = ?2, \
                 files = ?3, ready = ?4, updated_ms = ?5",
                params![session as i64, b, f, ready as i64, now_ms as i64],
            )
            .map(|_| ())
        })
    }

    pub fn newproject_brief(&self, session: u64) -> Result<Option<BriefRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT session, brief, files, ready, updated_ms FROM newproject_briefs \
                 WHERE session = ?1",
            )?;
            let mut rows = st.query_map(params![session as i64], |r| {
                Ok(BriefRow {
                    session: r.get::<_, i64>(0)? as u64,
                    brief: r.get(1)?,
                    files: r.get(2)?,
                    ready: r.get::<_, i64>(3)? != 0,
                    updated_ms: r.get::<_, i64>(4)? as u64,
                })
            })?;
            rows.next().transpose()
        })
    }

    /// Link a session to the project it created.
    pub fn set_owner_session_project(&self, id: u64, project: u64) -> Result<(), StoreError> {
        self.write(move |c| {
            c.execute(
                "UPDATE owner_sessions SET project = ?2 WHERE id = ?1",
                params![id as i64, project as i64],
            )
            .map(|_| ())
        })
    }

    /// Store the next version of a session's setup steps; returns its number (1, 2, ...).
    pub fn add_newproject_steps(
        &self,
        session: u64,
        steps: &str,
        why: &str,
        now_ms: u64,
    ) -> Result<u32, StoreError> {
        let (st, why) = (steps.to_string(), why.to_string());
        self.write(move |c| {
            let v: i64 = c.query_row(
                "SELECT COALESCE(MAX(version), 0) + 1 FROM newproject_step_versions \
                 WHERE session = ?1",
                params![session as i64],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT INTO newproject_step_versions(session, version, steps, why, at_ms) \
                 VALUES (?1,?2,?3,?4,?5)",
                params![session as i64, v, st, why, now_ms as i64],
            )?;
            Ok(v as u32)
        })
    }

    /// The newest version of a session's setup steps.
    pub fn newproject_steps(&self, session: u64) -> Result<Option<StepsRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT version, steps, why, at_ms FROM newproject_step_versions \
                 WHERE session = ?1 ORDER BY version DESC LIMIT 1",
            )?;
            let mut rows = st.query_map(params![session as i64], |r| {
                Ok(StepsRow {
                    version: r.get::<_, i64>(0)? as u32,
                    steps: r.get(1)?,
                    why: r.get(2)?,
                    at_ms: r.get::<_, i64>(3)? as u64,
                })
            })?;
            rows.next().transpose()
        })
    }

    /// Record what the owner did with a step and what its check said, replacing the earlier.
    pub fn put_newproject_step_state(
        &self,
        session: u64,
        row: &StepStateRow,
    ) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT INTO newproject_step_states(session, step_key, state, note, check_status, \
                 check_text, at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7) \
                 ON CONFLICT(session, step_key) DO UPDATE SET state = ?3, note = ?4, \
                 check_status = ?5, check_text = ?6, at_ms = ?7",
                params![
                    session as i64,
                    r.key,
                    r.state,
                    r.note,
                    r.check_status,
                    r.check_text,
                    r.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    pub fn newproject_step_states(&self, session: u64) -> Result<Vec<StepStateRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT step_key, state, note, check_status, check_text, at_ms \
                 FROM newproject_step_states WHERE session = ?1",
            )?;
            let rows = st.query_map(params![session as i64], |r| {
                Ok(StepStateRow {
                    key: r.get(0)?,
                    state: r.get(1)?,
                    note: r.get(2)?,
                    check_status: r.get(3)?,
                    check_text: r.get(4)?,
                    at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }
}
