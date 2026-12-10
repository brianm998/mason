# 2039: the Compose monitor copies the Swift badge and tip choices

Context: #2209 fixed the look of the task health badge (#2206) and the bar's ticks and live tip in the Swift monitor.

Decision: Compose draws the same thing from pure core types: `TaskBadgeStyle` (icon per kind, level warn/act/info, unknown is gray so held is never amber, a count when `also` is set) and `GraphProgress` segments with `ticks` and a `BarTip` (opacity falls over `stale_after_ms`; flash for 600 ms unless reduced motion). The card badge is 12 dp at scale 1, half outside the top-right corner, ringed in the canvas colour; the hover panel (desktop) and long-press dialog (phone) lead with `text` and `detail`; sidebar rows, the task page header and a 2 dp amber/red mark on the Home strip (never for info) carry it too. The phone card has no progress bar, so ticks and tip are desktop only.

Consequence: only status values in `clients/features.toml` changed (compose and android of task-health-badge: done).
