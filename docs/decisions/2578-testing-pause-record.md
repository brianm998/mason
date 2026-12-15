<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2578: The testing pause is a store record plus ordinary `tests:all` debts

Status: accepted (waits for the owner: it changes `suites.rs` and landing, both protected)

A testing pause is one row in `testing_pauses` and, for each task of its set, a normal open
`tests:all` debt whose reason names the pause. Landing, views and the debt payer already treat
that debt as the fast track, so nothing new decides what runs. The only change to that logic is
in `suites::skip_for`: a debt whose reason says `(landing)` skips tests only while the task is
in landing, which is what scope `landing` means.

Ending a pause moots the debts of tasks that have not landed (they are tested normally again);
landed tasks keep theirs, which is the full run the later end-of-pause test owes.

Expiry and `until_empty` completion are noticed lazily (coordinator pass, status, task entering
landing), not by a timer. Between passes an expired pause may still show as on in the store;
`status` and the fast track itself read it through `refresh`, so a stale row only matters to a
reader of the table.

Not verified: behaviour under a daemon restart mid-pause (the record and debts are in the store,
so it should resume, but no test restarts the daemon).
