# 1334: a long name-filtered narrowed run is split across runners

Decision: a narrowed run with name-filtered groups is split like the whole suite when the
recorded median times of its targets (filters ignored) sum to over 15 min. Under that, or with a
target that has no record, it stays on one runner.

- The filter is ignored in the estimate, so it errs long; a split costs a few runner starts, a
  45 min single run costs far more.
- Unfiltered picks keep splitting whatever their time, as before (#873, #880).
- The suite definition is unchanged; `dev_shard_command` already had the shard script.
