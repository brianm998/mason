# 2052: A `--bin` group has a run-time estimate

Status: accepted (task #2235)

`--bin NAME` maps to the recorded executable key `NAME`. A group that cannot be named counts as
the median recorded target time in `upper_estimate_ms` only (not in `estimate_ms`, which decides
small runs), and only when another group gives a time. A known target with no record still makes
the estimate unknown. Only where the same tests run changes.

Not verified: the speed-up on real runs.
