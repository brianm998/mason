# 3326 — Separate fold re-checks from plain promotions

A push can follow a lengthy fold re-check in the same promoting stay. Use
the live fold count even after the detail changes to pushing. Keep the step
id for alerts and use `promoting:fold` only for selecting the median. Allow
30 minutes until three completed fold stays exist, including when the fold
counter is visible. With history, use the usual figure rule during the
re-check and the existing three-times-median rule during the push.

Step rows lack detail. Match the last 128 re-check timestamps to batch ids
and stay intervals. Also recognize the moved-base debt note on the final
promotion, so recorded folds survive a restart. After a restart or eviction,
a fold that left no debt note can count as plain. This keeps the change in
display code without altering the store or landing outcomes.

Use the commit time of b882f0f8b4 as the earliest promotion start because
that change shortened promotion. The actual deployment time was not verified.
