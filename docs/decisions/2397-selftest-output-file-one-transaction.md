<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2397: Self-test output goes to a file; migrations commit once

Status: accepted.

A piped self-test child that prints more than the pipe holds blocks and is killed after the time
limit with no message. Its output now goes to a file and the updater reports the head of it.
`verify` reports a small diff instead of both dumps. Pending migrations run in one transaction, so
a failing step leaves the database where it was. The successor-takes-the-backup part is left for a
later change after the start-up milestones it depends on.
