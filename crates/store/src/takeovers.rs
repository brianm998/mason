// SPDX-License-Identifier: GPL-3.0-or-later

//! What each masond takeover cost the work in flight (migration 'takeovers', #2088): one row
//! per takeover. The columns are what the history lists need; the detail is a JSON body that
//! the daemon (`takeover_cost`) reads and writes whole.

use crate::{Store, StoreError};
use rusqlite::{params, OptionalExtension};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakeoverRow {
    pub id: u64,
    pub at_ms: u64,
    pub from_sha: String,
    pub to_sha: String,
    /// `planned`, `urgent`, `owner` or `crash`.
    pub kind: String,
    /// When the new daemon began to serve (0: it has not yet).
    pub served_ms: u64,
    pub body: String,
}

const COLS: &str = "id, at_ms, from_sha, to_sha, kind, served_ms, body";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TakeoverRow> {
    Ok(TakeoverRow {
        id: r.get::<_, i64>(0)? as u64,
        at_ms: r.get::<_, i64>(1)? as u64,
        from_sha: r.get(2)?,
        to_sha: r.get(3)?,
        kind: r.get(4)?,
        served_ms: r.get::<_, i64>(5)? as u64,
        body: r.get(6)?,
    })
}

impl Store {
    /// Add a takeover; its id.
    pub fn add_takeover(
        &self,
        at_ms: u64,
        from_sha: &str,
        to_sha: &str,
        kind: &str,
        served_ms: u64,
        body: &str,
    ) -> Result<u64, StoreError> {
        let (f, t, k, b) = (
            from_sha.to_string(),
            to_sha.to_string(),
            kind.to_string(),
            body.to_string(),
        );
        self.write(move |c| {
            c.execute(
                "INSERT INTO takeovers(at_ms, from_sha, to_sha, kind, served_ms, body) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![at_ms as i64, f, t, k, served_ms as i64, b],
            )?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// Replace a takeover's serve time and detail.
    pub fn update_takeover(&self, id: u64, served_ms: u64, body: &str) -> Result<(), StoreError> {
        let b = body.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE takeovers SET served_ms = ?2, body = ?3 WHERE id = ?1",
                params![id as i64, served_ms as i64, b],
            )?;
            Ok(())
        })
    }

    /// The takeovers, newest first.
    pub fn takeovers(&self, limit: usize) -> Result<Vec<TakeoverRow>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {COLS} FROM takeovers ORDER BY id DESC LIMIT ?1"
            ))?;
            let rows = st.query_map(params![limit as i64], row)?;
            rows.collect()
        })
    }

    /// One takeover by its id.
    pub fn takeover(&self, id: u64) -> Result<Option<TakeoverRow>, StoreError> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {COLS} FROM takeovers WHERE id = ?1"),
                params![id as i64],
                row,
            )
            .optional()
        })
    }
}
