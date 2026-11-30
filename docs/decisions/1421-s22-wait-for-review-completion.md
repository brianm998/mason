<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1421: s22 waits for the review to complete

## Context

s22 is quarantined as flaky. Section 3 reads `analyst-refused.txt` once the review's first proposal exists, but the daemon writes that file after filing every finding.

## Decision

Section 3 waits for the review's `last.completed`, which the daemon sets after the file is written. The budget stays 60 s. The proposal check follows the wait; no check is removed or weakened.

This edits an existing exit script (`scripts/exit/**`), so it needs the owner's approval.

## Alternatives

- Wait for the file itself. It would hide a review that writes refusals and never completes.
- Write the file before filing the proposals. The refusals include those the filing makes, so they are not known earlier.
- A longer wait or a sleep. Neither orders the two events.
