# 2223: reap GitHub runner holds whose run is over

Decision: a daemon-tick reaper asks GitHub about each lease hold and gives back the units of one whose run is completed, never made or recordless, after a 5 minute grace; a run still queued or in progress is never released. Adoption compares record paths so a record a lease already holds is not counted again. `mason status` shows how many in-use units GitHub confirms and names stale holds.

Why: units stayed counted after their run ended, so agents waited for runners that were free. The grace leaves the run's own caller time to collect its result. The change is in remote.rs and does not touch sched.rs or the scheduler crate, so no budget or gate changes.

Unverified: that the 2026-12-11 holds were stale rather than correct, and the behaviour against a real daemon and real GitHub.
