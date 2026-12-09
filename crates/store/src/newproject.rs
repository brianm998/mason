// SPDX-License-Identifier: GPL-3.0-or-later

//! The New Project wizard's brief (task 2113): one row per session. The brief and the starter
//! files are JSON the daemon reads and writes whole.

use crate::{Store, StoreError};
use rusqlite::params;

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
}
