#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Rebuild the first slowdown eval cases from the owner's event log (task 2271).
#
# Run it on the machine that has MASON's store (it reads a COPY of store.db), from the MASON
# checkout, with a `mason` that has `prompts eval capture`. Each case is written to
# .mason/evals/slowdown/<ticket>.toml; commit them only with the owner's approval (.mason/** is
# protected). A window the event log cannot rebuild enough of is reported and left out: nothing
# is filled in by hand. The expected answers are the ones the owner's recorded reviews gave.
#
# The start is looked for in the window (--window-start to --end) and printed in the case: read
# it before you commit it. The size is measured from the rebuilt facts, not quoted from the
# review (the reviews did not record one).
set -u
cd "$(git rev-parse --show-toplevel)"
MASON=${MASON:-mason}
PROJECT=${PROJECT:-mason}

cap() { # ticket series key window-start end cause work confidence
  echo "== #$1 ($2:$3, $4 to $5)"
  "$MASON" prompts eval capture --project "$PROJECT" --task "$1" --series "$2" --key "$3" \
    --window-start "$4" --end "$5" --expect-cause "$6" --expect-work "$7" --expect-confidence "$8" \
    || echo "LEFT OUT #$1: the event log cannot rebuild this window (see the error above)"
}

# 2026-11-13: monitor views slow. No timing series for the monitor's views is in the event log,
# so this window cannot be rebuilt: it is left out (tasks #283-#286 are the review's tickets).
echo "== #283 (2026-11-13 monitor views): LEFT OUT, the event log has no monitor view timings"

cap 694 lead_time '*' "2026-11-19 12:00 UTC" "2026-11-20 14:00 UTC" \
  "a fmt-only red landing batch was bisected one task at a time (11 runs of about 30 minutes), test-slot waits were about a third of task time, and hung tests held world slots" \
  "landing: the lead time of tasks through the landing batches" medium

cap 1057 step test "2026-11-23 12:00 UTC" "2026-11-24 15:00 UTC" \
  "the exit-script selector picked about 300 of 648 scripts for each change to the daemon crate, and duplicate local checks adopted at a restart pinned the compile and test slots" \
  "the test step (the exit-scripts suite)" medium

cap 1580 step test "2026-12-01 12:00 UTC" "2026-12-02 22:00 UTC" \
  "the daemon's it suite ran whole because the coverage map was too coarse, filtered picks got one runner, and the fail-first, cargo and exit-scripts phases ran serially" \
  "the test step" medium

cap 2012 step test "2026-12-06 12:00 UTC" "2026-12-07 15:00 UTC" \
  "the test step's exit-scripts selection picked 533-790 of 954 scripts (506 unmapped) and always ran out of time, an update abandoned checks aged 5-7 hours, and the Mac was held for heat overnight" \
  "the test step (exit scripts)" medium

echo "Now list them: $MASON prompts eval --step slowdown --dry-run"
