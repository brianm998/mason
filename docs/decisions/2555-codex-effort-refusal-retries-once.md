<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2555: A refused Codex effort is retried once at the nearest supported one

Status: accepted (task 2793)

## Context
The built-in Codex mapping sent `minimal` for light/low. The current model refuses it with a 400 `unsupported_value` on `reasoning.effort`, which failed the step as a code failure and counted against the task, though the cause is the provider configuration.

## Decision
- Codex's accepted efforts are low, medium, high, xhigh and max; the built-in (Light, Low) entry is `low`. Validation keeps refusing any effort outside the list.
- The Codex adapter recognises the refusal, restarts the session (or resume) once at the nearest supported effort in the message (the stronger on a tie), and reports an `EffortRetry` event. The runner records it, the daemon keeps one `provider_warning` alert per account naming the configured effort. The step is not failed for it. A second refusal, or a message naming no usable effort, ends as before.
- `mason provider test` runs a session at each effort the tier mapping can send, so a refusal is found before a task hits it.

## Consequences
The first session of a task with a bad effort pays one extra start. The alert is kept in memory only.
