<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3704: when the task lists animate (#3767)

The sidebar and the iPhone's Tasks tab animate on the ordered entry ids only, so a row's new
text never moves the list.

A change is immediate when any of these holds: motion is off or reduced; it is the view's first
list; a search narrows the list or its text changed; the project changed; or
`MonitorModel.sidebarEpoch` changed (the first sidebar or release trains after a reconnect or a
project change, and the list held while the window was hidden).

Otherwise a fold or unfold uses `motion.normal`, and a reorder uses `motion.move(count:)`. The
count is the entries that changed their order, not those that only shift because another
entered, left or passed them: by shifted positions, one new task at the top of a long list
would pass the limit and switch the motion off.
