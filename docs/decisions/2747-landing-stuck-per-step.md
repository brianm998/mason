# 2747: Judge stuck per landing step, from change, not from heartbeats

Stuck was decided per phase from the runs' quietness or 3x the phase's usual time, and polling
heartbeats counted as life, so a hung resolver or a PR waiting for review could read "ok". It is
now judged per step: only a changed figure, detail or run output is progress, the usual time is
per step id, a capacity wait warns and is never stuck, and a stacked batch inherits the stuck
state of the batch ahead. The alert `landing-stuck` is separate from `ci-stuck` and is not raised
where those already cover the batch. Display and an alert only; no verdict logic reads it.
