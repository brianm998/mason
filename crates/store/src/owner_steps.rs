// SPDX-License-Identifier: GPL-3.0-or-later

//! Revisions of a decision card option's owner steps (task 1622). The card keeps the steps the
//! agent wrote (version 0); each revision a steps chat makes is stored here as the next version,
//! so the card's hash, and with it a waiting answer, stays valid.

use crate::{Store, StoreError};
use rusqlite::params;

/// One stored revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepVersionRow {
    pub option: u32,
    pub version: u32,
    /// The steps as a JSON array.
    pub steps: String,
    pub why: String,
    pub session: Option<u64>,
    pub at_ms: u64,
}

impl Store {
    /// Store the next version of option `option` (1-based) of the card `card` of `task`.
    /// Returns the version number (1 for the first revision).
    #[allow(clippy::too_many_arguments)]
    pub fn add_step_version(
        &self,
        task: u64,
        card: &str,
        option: u32,
        steps: &str,
        why: &str,
        session: Option<u64>,
        now_ms: u64,
    ) -> Result<u32, StoreError> {
        let (card, steps, why) = (card.to_string(), steps.to_string(), why.to_string());
        self.write(move |c| {
            let last: i64 = c.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM owner_step_versions \
                 WHERE task = ?1 AND card = ?2 AND option = ?3",
                params![task as i64, card, option as i64],
                |r| r.get(0),
            )?;
            c.execute(
                "INSERT INTO owner_step_versions(task, card, option, version, steps, why, session, at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    task as i64,
                    card,
                    option as i64,
                    last + 1,
                    steps,
                    why,
                    session.map(|s| s as i64),
                    now_ms as i64
                ],
            )?;
            Ok((last + 1) as u32)
        })
    }

    /// Every stored version of the card's options, oldest first.
    pub fn step_versions(&self, task: u64, card: &str) -> Result<Vec<StepVersionRow>, StoreError> {
        let card = card.to_string();
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT option, version, steps, why, session, at_ms FROM owner_step_versions \
                 WHERE task = ?1 AND card = ?2 ORDER BY id",
            )?;
            let rows = st.query_map(params![task as i64, card], |r| {
                Ok(StepVersionRow {
                    option: r.get::<_, i64>(0)? as u32,
                    version: r.get::<_, i64>(1)? as u32,
                    steps: r.get(2)?,
                    why: r.get(3)?,
                    session: r.get::<_, Option<i64>>(4)?.map(|s| s as u64),
                    at_ms: r.get::<_, i64>(5)? as u64,
                })
            })?;
            rows.collect()
        })
    }
}
