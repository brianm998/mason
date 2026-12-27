<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3870: the task graph keeps its place on rotate and card size changes

Decision (#3766):

- The scroll is carried across a change as a number of slots and lanes from the start
  (`TaskGraphGeometry.keptScroll`), so the start stays the start and the nearest slot stays the nearest.
  Near the far end the scroll is cut to what can be scrolled.
- This applies with motion off too. The opening scroll to the running card is only for the first view of
  a visit; before, the desktop repeated it on every rotate to vertical.
- A change of text size stays immediate: it is the system's doing, not a press on the graph.
