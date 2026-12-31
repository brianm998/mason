<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4552: a red at a commit without the landed fix does not reopen the fix

A red whose commit does not contain what the fix task landed says nothing about the fix. It does
not reopen the task and files no new one; the incident stays "fix landed" and the daemon log says so.

- The landed commit is the `head` of the newest batch that lists the task as landed.
- When that or the red's commit cannot be resolved, the fix is reopened as before.
- A member landed early by a split batch is recorded under the batch's last commit once the batch
  ends, so a red between the two pushes is skipped. A later red of the tip still reopens the fix.
