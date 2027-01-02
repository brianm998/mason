# 4756: the test step runs windows-check, and never waits for it

Summary: `windows-check` runs in a task's test step again; with no runner within 5 minutes or a GitHub failure it is left to landing.

Decision 2967 made it landing's alone, as it took up to 40 min on every Rust change. A Windows
compile error then passed the whole test step and was found in a batch: eight batches were red in it
from 2026-12-29 to 12-31, 61 to 192 min each. A run now takes about 5 min on GitHub, beside the
longer suites, and holds no slot of this machine.

- The test step and `run_check` run it (`[binding.portability]`); landing and the post-land CI as before.
- For a suite of `level = "portability"` the test step waits the project's `pickup_timeout`, at most
  5 minutes, for a runner unit and for the pickup. Past that, or when GitHub fails, the suite ends `LeftToLanding`: unverified, never red, no debt.
- The rule is tied to the level, not a new suite key: the running daemon checks a change's
  definition with its own build and refuses a key it does not know.
- Landing's run is not bounded, and a tree the test step did not prove is run there. So the gate
  is not weaker than before.

This supersedes the part of 2967 that took `windows-check` out of the test step. Its lint credit stands.
