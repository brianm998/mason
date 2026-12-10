// SPDX-License-Identifier: GPL-3.0-or-later

//! Timing history for the slowdown detector (task 2268, decision 2070): one row per recorded
//! value in `timing_samples` (pruned after 30 days), the daily rollups in `timing_rollups`
//! (kept), and `change_log`, the changes the event log does not hold. The values written by the
//! timing tables' own writers (`record_suite_time`, `record_placement_time`, `record_wait`) go
//! in with them, through [`insert_sample`]; the daily pass adds the rest with a `src` so a
//! value it reads twice is kept once.

use crate::{Store, StoreError};
use mason_core::introspect::{Change, TimingRollup, TimingSample};
use rusqlite::{params, Connection};

/// How long the raw samples are kept: four weeks, more than the eight days the detector reads.
pub const SAMPLE_KEEP_MS: u64 = 30 * 24 * 3_600_000;

/// Add one value inside a writer's own write.
pub(crate) fn insert_sample(
    c: &Connection,
    at: u64,
    project: &str,
    series: &str,
    key: &str,
    value: u64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO timing_samples(src, at, project, series, key, value) VALUES (NULL,?1,?2,?3,?4,?5)",
        params![at as i64, project, series, key, value as i64],
    )
    .map(|_| ())
}

fn sample_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TimingSample> {
    Ok(TimingSample {
        at: r.get::<_, i64>(0)?.max(0) as u64,
        project: r.get(1)?,
        series: r.get(2)?,
        key: r.get(3)?,
        value: r.get::<_, i64>(4)?.max(0) as u64,
    })
}

impl Store {
    /// Add values read by the daily pass, each with the source that names it (`step:test:12:…`);
    /// one whose source is already there is skipped. How many were new.
    pub fn add_timing_samples(&self, rows: &[(String, TimingSample)]) -> Result<u64, StoreError> {
        let rows = rows.to_vec();
        self.write(move |c| {
            let mut n = 0u64;
            let mut st = c.prepare(
                "INSERT OR IGNORE INTO timing_samples(src, at, project, series, key, value) \
                 VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for (src, s) in &rows {
                n += st.execute(params![
                    src,
                    s.at as i64,
                    s.project,
                    s.series,
                    s.key,
                    s.value as i64
                ])? as u64;
            }
            Ok(n)
        })
    }

    /// Every value recorded in `[from, to]`, oldest first.
    pub fn timing_samples_between(
        &self,
        from: u64,
        to: u64,
    ) -> Result<Vec<TimingSample>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT at, project, series, key, value FROM timing_samples \
                 WHERE at >= ?1 AND at <= ?2 ORDER BY at, id",
            )?;
            let rows = st.query_map(params![from as i64, to as i64], sample_row)?;
            rows.collect()
        })
    }

    /// Drop the values older than `before`. How many went.
    pub fn prune_timing_samples(&self, before: u64) -> Result<u64, StoreError> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM timing_samples WHERE at < ?1",
                params![before as i64],
            )
            .map(|n| n as u64)
        })
    }

    /// Write daily rollups, replacing the rows of the same day, project, series and key (a day
    /// still filling is written again on the next pass).
    pub fn put_timing_rollups(&self, rows: &[TimingRollup]) -> Result<(), StoreError> {
        let rows = rows.to_vec();
        self.write(move |c| {
            let mut st = c.prepare(
                "INSERT OR REPLACE INTO timing_rollups(day, project, series, key, n, median_ms, \
                 p90_ms, sum_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            )?;
            for r in &rows {
                st.execute(params![
                    r.day as i64,
                    r.project,
                    r.series,
                    r.key,
                    r.n as i64,
                    r.median as i64,
                    r.p90 as i64,
                    r.sum as i64
                ])?;
            }
            Ok(())
        })
    }

    /// The daily rollups of the days from `day` on, by day, project, series and key.
    pub fn timing_rollups_since(&self, day: u64) -> Result<Vec<TimingRollup>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT day, project, series, key, n, median_ms, p90_ms, sum_ms FROM timing_rollups \
                 WHERE day >= ?1 ORDER BY day, project, series, key",
            )?;
            let rows = st.query_map(params![day as i64], |r| {
                Ok(TimingRollup {
                    day: r.get::<_, i64>(0)?.max(0) as u64,
                    project: r.get(1)?,
                    series: r.get(2)?,
                    key: r.get(3)?,
                    n: r.get::<_, i64>(4)?.max(0) as u64,
                    median: r.get::<_, i64>(5)?.max(0) as u64,
                    p90: r.get::<_, i64>(6)?.max(0) as u64,
                    sum: r.get::<_, i64>(7)?.max(0) as u64,
                })
            })?;
            rows.collect()
        })
    }

    /// Note a change the event log does not hold (a project reload, a placement-mode change).
    pub fn note_change(&self, at: u64, kind: &str, what: &str) -> Result<(), StoreError> {
        let (k, w) = (kind.to_string(), what.to_string());
        self.write(move |c| {
            c.execute(
                "INSERT INTO change_log(at, kind, what) VALUES (?1,?2,?3)",
                params![at as i64, k, w],
            )
            .map(|_| ())
        })
    }

    /// The noted changes in `[from, to]`, oldest first.
    pub fn changes_between(&self, from: u64, to: u64) -> Result<Vec<Change>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT at, kind, what FROM change_log WHERE at >= ?1 AND at <= ?2 ORDER BY at, id",
            )?;
            let rows = st.query_map(params![from as i64, to as i64], |r| {
                Ok(Change {
                    at: r.get::<_, i64>(0)?.max(0) as u64,
                    kind: r.get(1)?,
                    what: r.get(2)?,
                })
            })?;
            rows.collect()
        })
    }

    /// The landing batches that finished in `[from, to]`: `(id, project, started, finished)`.
    pub fn batches_finished_between(
        &self,
        from: u64,
        to: u64,
    ) -> Result<Vec<(u64, String, u64, u64)>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id, project, at, finished_at FROM batches \
                 WHERE finished_at IS NOT NULL AND finished_at >= ?1 AND finished_at <= ?2 ORDER BY id",
            )?;
            let rows = st.query_map(params![from as i64, to as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get(1)?,
                    r.get::<_, i64>(2)?.max(0) as u64,
                    r.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            rows.collect()
        })
    }
}
