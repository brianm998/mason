<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2443 · Repair the integration batch before splitting it

Status: proposed for owner approval.

A lint or interaction failure in the combined tree can often be repaired without sending a member back through development. Add an opt-in `fix` rung after the rerun in MASON's ladder, before any blame or split.

A repair adds one commit whose sole parent is the original integration head. Release still depends on the batch's ordinary verification, run on that exact head with the original suite selection. The weakened-check scan, protected paths, append-only rules, and dropped-line audit apply before verification. The audit protects lines landed on the base since each member branched, with the assembled union accounting for changes members already intended. If the session identifies conflicting intent, it reports the two tasks and leaves the decision to the existing ladder and owner.

Put `fix_max_lines`, `fix_timeout`, and `fix_attempts` under `[on_red]`. The defaults are 200 changed lines, 25 minutes for mechanical repair and the session, and, as amended below, three successful repairs and three failed attempts. A lint suite can name its mechanical repair by declaring a companion suite with the suffix `-fix` in the definition. Its command runs only during a repair attempt when the companion is left out of test steps and landing tiers. An ordinary suite table lets the deployed daemon validate the definition before the new rung is available. Mechanical changes pass the same gates as agent commits.

Record the outcome of each attempt separately from split probes. Record the exact repair SHA in the batch note and in each successfully landed member's attempt history. Keep the repository activation in a separate commit for approval and deploy the mechanism before enabling its configuration.

## Amendment: what counts against the budgets

`fix_attempts` counts successful repairs: commits that passed the gate and were verified green, and so became the batch's head. The default is 3 and the range 1 to 5. A failed attempt (refused by the gate, no change, timed out, session failed, still red) does not use it. In batch #1590 a repair that was right was refused by the gate and used the whole single-attempt budget, so a different, easily repaired red in the next round got no attempt.

A failed attempt is remembered against the red it tried to repair: the sorted failing suites plus failing test names. The batch does not retry that same red, including after a reopen. A different red still gets an attempt. A new key `on_red.fix_failures` (default 3, range 1 to 5) caps the failed attempts per batch, so repair sessions that keep failing cannot run for hours. Both are kept in the batch log directory beside the successful-repair markers (`fix-attempt-N`): `fix-failures` holds one `outcome`, signature line per failure, and `fix-inflight` marks an attempt in progress, so one cut off by a restart counts as a failure. Every attempt still gets a `landing-fix-runs.jsonl` line, and the batch note says which budget each attempt counted against.

A repair may edit a protected file that is new in the batch: absent at the base and added by a member branch. Nothing landed depends on it, and in batch #1590 the red was in `scripts/exit/s2862.sh`, added by a member. Protected files that exist at the base are still refused, and the weakening scan and dropped-line audit run on every repair, including edits to such new files.
