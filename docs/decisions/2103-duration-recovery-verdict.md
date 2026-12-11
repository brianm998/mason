# 2103: a duration is judged against its baseline, with three verdicts

Task #2269. Status: waiting for owner approval (verdict logic).

## Context
The close-the-loop pass called a fix `worked` when the metric fell by half (`WORKED_DROP`). For a duration that is wrong both ways: 40 min back to 22 when it used to be 20 is a full recovery that is not a halving, and 40 to 30 helped but became `didnt_help`, which proposes a revert.

## Decision
For `duration_median_ms` findings that carry a baseline (the median over the days before the regression, stored when filed), compare the after-window median with it:

- `recovered`: at most **10%** above the baseline. 10% is inside the usual day-to-day spread of a median, and well below the 30% rise (`slowdown_rise`) that made it a finding, so a recovered series would not be flagged again.
- `partial`: not recovered, but at least **a third** of the gap (found value minus baseline) is closed. A third is clearly more than noise; below it a revert proposal is the honest answer.
- `no_change`: anything else, including worse.

`partial` closes the finding and files one new `slowdown` finding for the remaining gap, citing the first finding and the landed task. `no_change` proposes a revert as `didnt_help` does and lets the detector file the slowdown again. Rates, and durations without a baseline, keep the halving rule unchanged.

## Consequences
The baseline lives in `findings.source_keys` as `baseline:<ms>`; no migration. A `partial` chain can repeat while a gap remains; each step needs a fix to land.
