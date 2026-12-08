<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1861: refine is a read-only pass whose brief is trusted only when the owner approves

**Decision.** Proposed tracker tasks are refined automatically (`[tracker] refine`, default
`auto`). The session is read-only, light tier, lowest rank in the `llm:*` queue, and has no
effect on failure. Its brief is a note and a marker, never a state; outside text gains no trust
by passing through it. Approving a `ready` brief makes it the plan (`plan.json`) and the task
skips explore (`ApprovedRefined`, so the approve event sets `explored`); `--explore` keeps explore.

**Why the protected files.** `prompts.rs`: the refine prompt and the owner section for an approved
brief. `core/src/task.rs`: the marker and the flag the approve event sets. `adapter-api/src/contract.rs`:
`submit_brief` and its validation (cycles, exit tests, every touched file in a part).

**Cost of changing it.** Debounce uses stored stamps (issue edit file, note times), not a timer;
the cap is in the store. A refine note is excluded from the owner section of prompts.
