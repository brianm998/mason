<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1866: a landing queued for the next batch is not stuck:task

Exempt `queued_to_land` from `stuck:task` and `stuck:long` rather than counting from the batch
resume: the daemon already has the fact, and no new plumbing is needed. Add
`stuck:landing-queue` so a queue that never forms is not unwatched. Add `queue_held` so a drain
or network outage, which the landing findings already judge, does not raise it as well.
