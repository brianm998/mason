# 1971: progress bar on graph cards

Decision: the graph card draws a segmented bar from the monitor's existing progress cells, with no daemon change.

- Fill follows the sidebar's rule: a percentage is never estimated; no total means the track only.
- The bar is wrapped in `LiveProgress`, so live progress redraws that card's bar only. The card's spoken label reads the resting (sidebar) cells instead, so it does not make the card observe live progress; it can lag one view behind.
- Only running and waiting cards get a bar; problem and done cards do not.
