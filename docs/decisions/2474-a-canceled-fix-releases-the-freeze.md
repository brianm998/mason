<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2474: a canceled fix releases the base-CI freeze

Status: accepted.

On 2026-12-13 a gate job on star went red, the watch filed fix #2714 and froze naming it. #2714
was canceled and the job went red again on the same commit. The freeze kept naming #2714, the only
task landing lets through, and the watch filed nothing new because the canceled task's `covered`
run made the red look already handled. The real fix, #2726, could not land until the owner edited
the saved state by hand.

Decision:

- A red job that holds the freeze and whose ticket is a canceled task is freed in the next pass:
  ticket, coverage and landing time are cleared, and the job is due at once (whatever the age of
  its red).
- An open task whose title or body names the job is taken up as its ticket before anything is
  filed; otherwise a new fix is filed by the long-red rule. The canceled task is not taken for
  cover again by its title or by the run it cites.
- The freeze itself does not change: it names the job's ticket, so it names the adopted or new
  task from the same pass, and still lifts only when the job is green on the base.
- `mason landing` marks a freeze whose named fix is canceled until the pass replaces it.
- A red job that holds no freeze keeps its canceled ticket (the owner closed it on purpose).
- Only a canceled task is freed. A failed one may be retried and keeps its place.
