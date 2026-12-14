<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2463: a cut-off run reruns only what did not finish

Status: accepted.

A cargo-workspace run is limited to 60 minutes. Batch #1508 (1,699 tests on one runner) was cut
off twice and held after 2 h 14 min; #1512 was cut off at 58 minutes with most executables after
the `it` binary never run; on #1519 GitHub shut down two of four shard runners after four
minutes. Each time the whole pick ran again, and the serial landing queue waited behind it.

Decision:

- When a batch's narrowed run is cut off and its log shows no failure, the rerun takes the
  batch's own pick without the test executables that finished green (`cutrerun::rest_of_pick`).
  A whole-package group that is part finished is cut to the executables left, because cargo runs
  doc tests last. The rerun is a narrowed pick split by the usual bounded landing rule
  (decision 2423); the batch note says how many executables were kept.
- An executable counts as finished only when every shard that was cut off ended its block for
  it: a shard that never reached it leaves it to run again. A log that names a failure, shows no
  finished executable, or has a group this cannot place gives no plan, and the whole pick runs
  once as before (the "timed out once" path).
- Nothing is green on partial evidence (decision 2437 stands): only the rerun's own green
  verdict lands the batch, and the finished executables it leaves out were all green in a run
  that showed no failure. A second cut-off is handled as today: the tests running at both kills
  are bisected alone and their task is blamed (`timed out twice`).
- The likely hang is a test still running at the kill whose reported run time (libtest's "over
  60 seconds") is at least five times its recorded median. A test with no record is not named on
  time alone. It runs in a shard of its own (`Suite::isolate`, `cutrerun::isolate`); a pick with
  a hang is split even when it would stay on one runner. Tests unknown to the store hash to any
  shard, the hang's included.
- A cut-off log of a split run is its shards' outputs under `--- shard K ---` headings, with
  `(finished)` for a shard that ended on its own. The cut output used to drop the finished
  shards and a cut wave dropped the earlier waves; both are kept now.
- A shard whose runner was lost or shut down without a result before the limit is a missing
  shard: it runs again alone, and counts neither as a cut-off nor as a red.

Limit: `scripts/test-shard.py` (protected) prints an executable's lines only after it ends, so a
hang inside a sharded run shows nowhere in the output. The hang is named from unsharded or
local logs only; in a sharded run the per-executable limit of the shard script kills it.
