<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4258: pacing never blocks the only available provider

Approved by the owner on 2026-12-28. On that day claude hit its 5-hour limit while codex was
paced, and all agent work stopped for an hour although codex still took sessions.

**Rule.** A paced account (usage pace or parked context) is used when every other account the
request may structurally use is held, and at least one is.

- A `credits` or `budget` hold is left out of that count: it can last weeks and must not switch
  pacing off while the main accounts are fine.
- A full or only paced account is not held, so pacing stays.
- A single usable account is paced as before.
- An account whose next session costs extra is never let through, under either spend policy.
- Holds, session limits, the tier floor, a project's pin and account list (for automatic
  choices) and fiscal restraint are unchanged.
- The owner's Move ignores pacing.

**Trade-off.** The account left may run out before its reset. It then holds, as any account at
its limit, and the work waits for a reset; before, it waited while quota was still there.
