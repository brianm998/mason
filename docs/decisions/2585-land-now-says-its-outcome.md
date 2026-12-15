# 2585: Land now says its outcome and skips the suites on a queued task

Status: accepted (owner approval needed: `landing`-adjacent behaviour).

Land now on a queued task flagged it `now`, which gave it a batch of its own but still ran its
suites. It now flags `now_running` when the task is in Landing, so the batch of one stops the
suites like a running batch does (lint, build floor, freeze remain; skipped suites are debts).
The response states the result instead of "marked": freeze, red batch, running batch, or the
batch it runs beside. `crates/daemon/src/landing.rs` is not edited.
