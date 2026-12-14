<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2527: Timeline page geometry

Status: accepted

The rules below are the contract the Compose port (#2622) copies; `schemas/golden/timeline/*.expected.json`
holds the expected rows (`"taskId:state"` per bar, in time order) for every golden, with all states
shown (`all`) and Queued hidden (`queuedHidden`).

1. Bar states: queued, exploring, developing, testing, review, landing, needs_attention, failed,
   proposed, deferred. `landed` and `canceled` are never bars. Proposed and Deferred start hidden.
2. A span with `end_ms` 0 runs to `now`. Window = `[now - span, now]`; positions are fractions of it.
3. Spans whose state is hidden are dropped; a task with no visible bar is left out.
4. A task occupies its row from its first visible bar's start to: end of its last `landing` span
   (start of `landed` when there is none) plus the badge, when the last span is `landed`; the start of
   `canceled`, when canceled; else `now` (Failed and Needs attention hold the row). Hidden stretches
   inside are blank.
5. Badge width = window/60 and minimum gap = window/400 (integer ms, truncated).
6. Tasks not touching the window are left out. Sort by (occupied start, id); each takes the lowest row
   whose previous end + gap <= its start.
7. Bars are clipped to the window; the hover text uses the real times. Tick/badge marks outside the
   window are not drawn.
8. Axis ticks at whole local hours: 1 h step for a window up to 8 h, 3 h up to 36 h, 12 h up to 96 h,
   else 24 h; a tick at local midnight is a day tick.

Colour tokens: `state_*` in `clients/tokens.toml`. Not verified: the colour-blindness separation was
chosen from the Okabe-Ito set, not measured.
