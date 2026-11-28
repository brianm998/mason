# 1340: the exit-script selector reads each script once

Decision: `scripts/select-exit-scripts.sh` collects the fixed strings and regexes for all changed
paths while it walks the list, then runs one `grep -lF -f` and one `grep -lE -f` over all scripts,
instead of one grep per script per changed path. The selection rules are unchanged; only the
number of file reads is.

- The module-and-crate pair (`pick2`, changed `src/<stem>.rs`) still costs two greps per changed
  source file, but each is a single grep over a file list, and the second reads only the first's hits.
- Owner approved 2026-11-27 (pipeline-health review). No protected path is touched.
- Not verified: wall-clock gain on a loaded Mac (no timing assertion by design).
