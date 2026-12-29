# 4057: the run at the base of red exit scripts names them, on the host that showed them

SPDX-License-Identifier: GPL-3.0-or-later

Task #3751 (run 23757) was charged for s18, red on develop: the run at the base made its own
coverage selection, which did not hold s18, and passed (#4311).

- The base run of an exit-scripts suite is given the ids of the scripts that really failed, and
  nothing else. A cached whole-suite baseline is not used for them, and none is stored.
- It is pinned to the host of the red run (this Mac, the node, or GitHub): s18 is red on macOS
  and green on Linux. A host that does not take it gives no base result, never another host's.
- A script the base run did not run (no line for it, `not run`, or deferred) is not excused, stays
  the task's red, and is reported as not checked at the base. This also holds when the run gave
  no result at all; unlike a named `rerun` check (#2390), it does not become an infrastructure
  failure.
- A script absent from the base is judged as before (`judge_absent_scripts`).
- Trade-off: failing lines that are no script id (`select-exit-scripts`) are no longer compared
  with the base.
