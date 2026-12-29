<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4217: The owed post-land run fits its time, and a complete post-land run is a verdict

## Owed exit scripts

- A run is given only the owed scripts whose estimate (`scripts/exit/weights.txt`, 60 s without
  one) fits the runner suite's `timeout` less the runner's 120 s margin. The ones the coverage map
  selects for the landed range go first, then the oldest owed. A script too long for what is left
  is passed over.
- The run is green when every script it started passed. It is unfinished when a started script was
  cut, when the suite was killed or named nothing, or when no owed script fits. What was not
  started stays owed.
- A script whose estimate is over the whole budget is never started here. Only the scheduled full
  test runs it.

## Unproven landings

A post-land run of a range counts as the verdict of the batches it ran for (`unproven_landings`)
when its range part was green or red and ran every suite the range picked. It does not count when
a suite was cut, timed out, or left out whole by the landing step's test groups, or when the run
gave no result. A range that picks no suite counts: there was nothing to run.

The result is kept as `postland_runs.complete`. No `base_verdict` row is written: such a row also
says that every product compiles and lint passes, and the update channel, the releases and the
start of new task branches read it. A post-land run does not show that.

The flag is about the range part. If the same run's owed scripts were cut, the run is recorded
`unfinished` and its range is still checked.
