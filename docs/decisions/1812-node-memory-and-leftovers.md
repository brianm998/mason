# 1812: nodes check memory and stop leftovers

Status: accepted (task 2030).

Context: on 2026-12-07 a 36 GB node at `max_jobs = 10` swapped heavily and kept processes of
finished jobs for days.

Decision:
- A node refuses new jobs while memory pressure is above normal or swap in use is over
  `max_swap_used_gb` (default 4; 0 disables). Running jobs continue. Unknown readings never refuse.
- When a job ends, the node stops its own user's processes whose program or working directory is in
  the job's slot, SIGTERM then SIGKILL, before the slot is reused. The node never stops itself.
  A restarted node does not clean slots of jobs that ended before the restart.

Alternatives: a per-job memory cap (needs cgroups, not on macOS); killing by process group (a
detached daemon leaves the group).
