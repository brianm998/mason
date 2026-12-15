<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2420: One list of landing steps, recorded per batch

Status: accepted.

Batches report a canonical, ordered list of steps (`mason_core::landing_step::StepId`, documented in
`docs/landing-steps.md`) instead of only coarse phases. They are recorded in a new `batch_steps`
table; `batch_phases` and the phase strings stay for older monitors. Being held for capacity is a
waiting reason on a step, not a step. A batch plans forming, merging and promoting always, and
records the optional steps (lint, build, suites, fast, ci) that do not apply as skipped. A
verification round re-enters the steps with the round plus one; the checks that the red ladder and
the post-base-move re-check call do not move the batch between steps. `ended` is written when the
runner is done, after the post-land tier, so a batch holding the slot there is live.

Reporting only: no verdict, gate, ordering or slot decision reads the steps.
