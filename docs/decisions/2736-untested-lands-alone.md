# 2736: an untested task lands in a batch of its own

Decision: a task with an open skip debt on the test step is never batched with others and never lands alone on lint and a build under `verify = "after"`.

Why: its tests run for the first time in landing; a batch of one makes a red blame it directly, without a split search over tested tasks.

Alternatives: leaving it to the split search (costly, batch #1626); excluding it from landing (would stall owner-skipped tasks). `land now` and `force` stay as owner decisions.
