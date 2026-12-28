<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4072: A proven close of a red-fix task needs no card

Extends decision 0249.

- A task MASON filed for a red (red-fix mark, `ci-red:` key or the CI watch's line in its body)
  gets the 2 h veto window on every `submit_close`. The trust value is not used and not changed:
  the red filers file with the owner's trust.
- It closes with no card when MASON can check the close itself: `fixed_by` is on the base tip and
  in none of the commits the body says the red was seen at (a later batch that met it counts), or
  the duplicated task of the same project was merged.
- A red with no commit (a release signature) or a git read that fails asks as before.
- The close is `ClosedNoChange` with a `fix_moot` intervention row. No hold, ledger entry or
  verdict changes.
- Trade-off: `ClosedNoChange` cannot be revived (`mason task revive` takes canceled tasks only).
  A red seen again is filed again.
