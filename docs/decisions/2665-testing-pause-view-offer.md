# 2665: when the views offer a testing pause

Decision: the landing card offers a testing pause to the owner only, when none is on and any one
threshold of `testing_pause_hint` is exceeded (tasks waiting, age of the oldest, median of the last
three landed batches). Each is "over", so a value at the threshold does not trip it.

Why: the 2026-12-14 queue (84 tasks, hours per batch) was only noticed by hand. The thresholds
default to 30 tasks, 4 h, 60 min and can be set per project in `landing.toml`.

Alternatives: a `[landing]` table (the file has none, so a top-level key); deriving the fast-track
time from lint and build step runs (the landing runs keep no per-tier time, so recent all-immune
batches stand in for it); sending the offer to every viewer and letting clients hide it (rejected:
the daemon already knows the viewer, and a non-owner should never be told to press it).
