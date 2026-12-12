# 2185: a red shard records a reason when it names no failure

Status: accepted (stage s2410)

A job cut off by its time limit reports a cancel, so its log has no `FAILED:` line. Such a shard was red with an empty signature list and could not be ticketed. `red_signatures` now returns one `shard red: <reason>` entry in that case only; a log that names failures is unchanged. The entry is not a cargo target or test name, so `red_groups` never reruns it. The pull-request path (`ci_watch::signatures`) is untouched.

Alternative rejected: raising the job limit or the shard count here; both are protected files and need the owner.
