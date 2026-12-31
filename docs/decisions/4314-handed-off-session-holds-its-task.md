<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4314: a handed-off session holds its task until Done

Task 4274.

- The state column names the app (`in_claude`, `in_codex`) and `last_ms` is when the session was
  handed off, so no migration is needed. Clients see `state: "handed_off"` and
  `handoff: {app, at_ms}`.
- The session is marked only after the caller reports that the app opened.
- MASON cannot see the app, so only Done ends the hold, or `[sessions] idle_end_h` hours from the
  hand-off (0: never). The session is then open again, not ended.
- Only that task's agent steps wait. A step already running is not stopped.
- While handed off the session takes no message and no settings change.
