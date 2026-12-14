<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2533: show a node's jobs by owner next to the broker's count

Status: accepted

The node reports its running jobs with ids; the coordinator matches each to a broker unit held for the same owner (`running::classify` on the job id gives task or batch). A job with no unit left is `not held`; another coordinator's jobs are never held by this broker. The gap line and the per-job list are in `mason resources` (`count_views`). A gap seen on two polls in a row is a notice (logged and shown as `notice:`), not an alert.

Cause of the gap: **not established.** Reading the code, the ways a node can run more than the broker holds are (a) jobs of another coordinator (the node's `jobs.running` counts all coordinators; the list now marks them `other coordinator`), (b) a job whose lease ended while the node job kept running (a coordinator restart or abandoned run: the id is then listed with no unit), and (c) `release_stale_holds` choosing holders by count only, so it can release a live job's unit while an orphan's count remains. The list tells these apart on the next occurrence; no behaviour was changed for any of them, because that needs the evidence the list now collects. Follow-up: once a gap is seen, decide whether the sweep should stop jobs this coordinator has no run for.

Not verified: any of (a)-(c) against a real node. Quiet = no output for 10 minutes; CPU is not read.
