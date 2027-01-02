// SPDX-License-Identifier: GPL-3.0-or-later

//! Which landed change each fix task repairs (migration 'fix_causes', #5055).

use crate::{Store, StoreError};
use rusqlite::{params, Connection};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixCauseRow {
    pub fix_task: u64,
    pub project: String,
    /// `batch`, `task` or `commit`.
    pub cause_kind: String,
    /// The batch or task number, or the commit.
    pub cause_id: String,
    /// `revert`, `blame`, `bisect`, `first_bad` or `diagnosis`.
    pub how: String,
    pub at_ms: u64,
}

fn rows(
    c: &Connection,
    filter: &str,
    p: &[&dyn rusqlite::ToSql],
) -> rusqlite::Result<Vec<FixCauseRow>> {
    let mut q = c.prepare(&format!(
        "SELECT fix_task, project, cause_kind, cause_id, how, at_ms FROM fix_causes {filter} \
         ORDER BY rowid"
    ))?;
    let found = q.query_map(p, |r| {
        Ok(FixCauseRow {
            fix_task: r.get::<_, i64>(0)? as u64,
            project: r.get(1)?,
            cause_kind: r.get(2)?,
            cause_id: r.get(3)?,
            how: r.get(4)?,
            at_ms: r.get::<_, i64>(5)? as u64,
        })
    })?;
    found.collect()
}

impl Store {
    /// Record a cause of a fix task. The same fix, cause and way of finding it is kept once.
    pub fn add_fix_cause(&self, row: &FixCauseRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO fix_causes(fix_task, project, cause_kind, cause_id, how, \
                 at_ms) VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    r.fix_task as i64,
                    r.project,
                    r.cause_kind,
                    r.cause_id,
                    r.how,
                    r.at_ms as i64
                ],
            )
            .map(|_| ())
        })
    }

    /// What the fix task `fix` repairs, oldest row first.
    pub fn causes_of_fix(&self, fix: u64) -> Result<Vec<FixCauseRow>, StoreError> {
        self.read(|c| rows(c, "WHERE fix_task = ?1", &[&(fix as i64)]))
    }

    /// The fixes that name the cause `kind` `id`.
    pub fn fixes_of_cause(&self, kind: &str, id: &str) -> Result<Vec<FixCauseRow>, StoreError> {
        self.read(|c| rows(c, "WHERE cause_kind = ?1 AND cause_id = ?2", &[&kind, &id]))
    }

    /// Every row that names a task as a cause.
    pub fn task_causes(&self) -> Result<Vec<FixCauseRow>, StoreError> {
        self.read(|c| rows(c, "WHERE cause_kind = 'task'", &[]))
    }
}
