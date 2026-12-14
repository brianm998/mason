<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2475: debts settle on their own thread

Status: accepted.

Settling open debts ran at the end of `record_ci_greens`, on the CI-watch thread that serves every
project. With 310 open debts a pass started one `git merge-base --is-ancestor` process per debt,
suite and candidate green, and its memo is empty after each restart; the 14:29 update on
2026-12-13 left the watcher without a pass for half an hour, so every project's CI freeze was set
and lifted late.

Decision:

- `record_ci_greens` records greens and wakes the `debt-settle` loop (`suites::request_settle`).
  That loop settles the open debts on its own thread, at most every two minutes. Other callers of
  `settle_debts` (after a payment run, the idle pass) are as before.
- Ancestry is answered from the ancestor set of the descendant commit, listed by one `git
  rev-list`. A commit's ancestors never change, so sets are kept, and a moved tip is built from the
  newest kept tip it descends from (`rev-list new ^old`). A name that is not a full commit, or a
  `rev-list` that fails, asks `git merge-base --is-ancestor` as before.
- A debt whose proof inputs equal those of its last look that closed nothing is not looked at
  again, for at most an hour. The inputs are the tip, the landed commit, the debt's own record, and
  per suite the greens, greens with skips, red record, known-red ledger and the landing batches'
  runs. After a restart everything is looked at once.
- `crates/daemon/src/suites.rs` is a protected file. Which debts close, with which proof, and the
  text written in `how` do not change; only when and on which thread the work runs, and how
  ancestry is computed. The owner's approval is needed for that file.

Limit: the skip depends on the list above being every input of the proof functions. A missed input
delays a close by up to an hour (or a restart); it cannot close a debt that the full pass would not.
