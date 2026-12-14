<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2412: Refresh the coverage map after landings, not once a day

Status: accepted.

A map rebuilt daily is stale within hours at this landing rate, and every stale entry is a test
added to each step. A landing now files a coverage request when the stale estimate is over
`[coverage] refresh_stale` (300), at most once per 2 h of map age; the incremental run re-measures
only the stale tests. The hook in the protected `landing.rs` is a single call so the policy lives
in `covmap.rs`. The attention line after 12 h without a refresh is a safety net for a job that
cannot run.
