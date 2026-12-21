<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3223: a wait on a cancelled fix is settled by the ledger

Decision: when the task a failed task waits for is cancelled or failed, `pass_waits` reads the
red tests from the waiting task's failure and the known-red ledger decides: lifted means retry,
another open fix means move the wait, still red with no fix means recovery.
Why: owner-cancelled fix tasks are often moot because develop was fixed directly; recovery ended
at the owner for nothing. Consequence: a still-held test with no open fix keeps today's path.
