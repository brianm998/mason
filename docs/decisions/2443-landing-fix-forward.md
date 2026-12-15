<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2443 · Repair the integration batch before splitting it

Status: proposed for owner approval.

A lint or interaction failure in the combined tree can often be repaired without sending a member back through development. Add an opt-in `fix` rung after the rerun in MASON's ladder, before any blame or split.

A repair adds one commit whose sole parent is the original integration head. Release still depends on the batch's ordinary verification, run on that exact head with the original suite selection. The weakened-check scan, protected paths, append-only rules, and dropped-line audit apply before verification. The audit protects lines landed on the base since each member branched, with the assembled union accounting for changes members already intended. If the session identifies conflicting intent, it reports the two tasks and leaves the decision to the existing ladder and owner.

Put `fix_max_lines`, `fix_timeout`, and `fix_attempts` under `[on_red]`. The defaults are 200 changed lines, 25 minutes for mechanical repair and the session, and one attempt. A lint suite can name its mechanical repair by declaring a companion suite with the suffix `-fix` in the definition. Its command runs only during a repair attempt when the companion is left out of test steps and landing tiers. An ordinary suite table lets the deployed daemon validate the definition before the new rung is available. Mechanical changes pass the same gates as agent commits.

Record the outcome of each attempt separately from split probes. Record the exact repair SHA in the batch note and in each successfully landed member's attempt history. Keep the repository activation in a separate commit for approval and deploy the mechanism before enabling its configuration.
