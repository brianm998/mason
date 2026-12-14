// SPDX-License-Identifier: GPL-3.0-or-later

//! Which drafts of a train go over its cap (task 2524, `[train.drafts] keep`). Pure: the
//! daemon gathers the build records, asks this which builds to delete, and acts.
//!
//! A build counts when MASON made it and its draft still exists: it ended `ready` or
//! `failed-after-upload`, and its visibility is `draft`, `superseded` or `failed`. A build
//! still running, a public one, a discarded one and one whose draft the runner already deleted
//! are not counted and never chosen. The newest `ready` build is never chosen, even when it is
//! the oldest candidate left.

use crate::visibility::V;

/// How a build ended, as far as drafts care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// No outcome yet, or `unconfirmed`: the run may still be going.
    Open,
    Ready,
    /// The build failed after the draft was uploaded: the draft is kept.
    FailedAfterUpload,
    /// Failed before upload or cancelled: the runner deleted the draft.
    NoDraft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub build: u64,
    pub visibility: V,
    pub end: End,
}

fn has_draft(r: &Row) -> bool {
    matches!(r.end, End::Ready | End::FailedAfterUpload)
        && matches!(r.visibility, V::Draft | V::Superseded | V::Failed)
}

/// The builds to delete, oldest first, so that at most `keep` counted drafts remain where
/// the rules allow.
pub fn over_cap(rows: &[Row], keep: u32) -> Vec<u64> {
    let mut counted: Vec<&Row> = rows.iter().filter(|r| has_draft(r)).collect();
    counted.sort_by_key(|r| r.build);
    let over = counted.len().saturating_sub(keep as usize);
    let newest_ready = rows
        .iter()
        .filter(|r| r.end == End::Ready && r.visibility != V::Discarded)
        .map(|r| r.build)
        .max();
    counted
        .iter()
        .filter(|r| Some(r.build) != newest_ready)
        .take(over)
        .map(|r| r.build)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(build: u64, visibility: V, end: End) -> Row {
        Row {
            build,
            visibility,
            end,
        }
    }

    fn ready(n: u64) -> Vec<Row> {
        (1..=n).map(|b| r(b, V::Draft, End::Ready)).collect()
    }

    #[test]
    fn ten_drafts_and_keep_eight_deletes_the_two_oldest() {
        assert_eq!(over_cap(&ready(10), 8), vec![1, 2]);
        assert!(over_cap(&ready(8), 8).is_empty());
    }

    #[test]
    fn a_public_build_is_neither_counted_nor_deleted() {
        let mut rows = ready(10);
        rows[4].visibility = V::Public;
        // Nine drafts count: one over.
        assert_eq!(over_cap(&rows, 8), vec![1]);
    }

    #[test]
    fn a_running_build_and_the_newest_ready_one_are_kept() {
        let rows = vec![
            r(1, V::Draft, End::Open),
            r(2, V::Draft, End::Ready),
            r(3, V::Draft, End::Ready),
        ];
        // Keep one: build 2 goes; 3 is the newest ready; 1 is running and not counted.
        assert_eq!(over_cap(&rows, 1), vec![2]);
        // Only the newest ready build counted: nothing to delete even over the cap of 1.
        let one = vec![r(1, V::Draft, End::Open), r(2, V::Draft, End::Ready)];
        assert!(over_cap(&one, 1).is_empty());
        // The newest ready build is the oldest candidate once the rest are gone from the count.
        let rows = vec![
            r(1, V::Failed, End::FailedAfterUpload),
            r(2, V::Draft, End::Ready),
        ];
        assert_eq!(over_cap(&rows, 1), vec![1]);
        let rows = vec![
            r(5, V::Draft, End::Ready),
            r(6, V::Failed, End::FailedAfterUpload),
        ];
        assert_eq!(over_cap(&rows, 1), vec![6]);
    }

    #[test]
    fn failed_drafts_count_and_builds_without_a_draft_do_not() {
        let mut rows = ready(7);
        rows.push(r(8, V::Failed, End::FailedAfterUpload));
        rows.push(r(9, V::Draft, End::Ready));
        rows.push(r(10, V::Discarded, End::Ready));
        rows.push(r(11, V::Draft, End::NoDraft));
        // Nine counted (1-9), keep 8: build 1 goes.
        assert_eq!(over_cap(&rows, 8), vec![1]);
    }

    #[test]
    fn superseded_drafts_count() {
        let mut rows = ready(9);
        rows[0].visibility = V::Superseded;
        assert_eq!(over_cap(&rows, 8), vec![1]);
    }
}
