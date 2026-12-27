# 3598: how a post-land run ends

Task #3878. Applies to the runs after landing: the range run and owed exit scripts of
`verify = "after"`, the `post_land` tier, and the run after an outside push.

## Outcomes

Each run stores one row (`postland_runs`) with one outcome:

| outcome | meaning |
|---|---|
| `green` | passed, a red did not come back on the rerun, or there was nothing left to run |
| `red` | with what it led to: hold and fix task, revert, or freeze |
| `unfinished` | nothing ran and failed; what did not run stays owed |
| `no_result` | with why: network, restart, no checkout, cut at the runner limit |

A run made of two parts (range and owed scripts) takes the worse word (red, then no_result,
unfinished, green) and keeps both reasons. The word is also the `post_land` step's outcome, and
each batch of the run gets the line `post-land run: <word>: <reason>` in its note.

## Two verdict changes

- A first run that names a test that ran and failed, whose rerun gives no result, keeps the red:
  admissions are held and a fix task is filed. Before, it returned with nothing recorded. A rerun
  that gives no result excuses nothing.
- A bisect run that gives no result holds with the newest landing still suspected, and reverts
  nothing. Before, it returned with nothing recorded.

A red owed-scripts run whose rerun gives no result still holds nothing: the scripts stay owed, and
the run is recorded as `no_result`.

Task #3993: the landings of a `no_result` run are run again (decision 2870). A bisect or a
confirming run is compared with the range run by the red names: red on one of them is red; none of
them red and each finished is green; else it is no result.

## Waiting time

`mason report` closes a landed batch when it finished. Its `post_land` step takes no waiting time.
