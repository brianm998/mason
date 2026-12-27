<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3872: what moves on the desktop Landing page (#3772)

Tasks slide only when a new view changes their order. A change that keeps the order, such as a time or a longer
line that pushes rows down, is immediate, so that text never looks like a task changing place. The placement uses
the shared `animatePlacement` with the `move` spec, not the board's spring.

A new batch only fades in (its room opens at once); a batch that ends shrinks and fades.
