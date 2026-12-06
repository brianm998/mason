# 1664: top bar mascot limits and the order of giving way

Status: accepted (task 1679)

The mascot spans 48 pt to the illustration size (96 pt), capped at two tile rows. A bar that does not fit gives up width in a fixed order: the mascot shrinks, the count tiles wrap into two rows in reading order, and only then do the usage and info texts truncate. Nothing is hidden and nothing else resizes. Choosing a form is done by measurement (`ViewThatFits`, a `SubcomposeLayout`), not by layout priorities that let a child reach zero.

Usage text is split in the client at ", resets "; the daemon's strings are unchanged so other clients and the speech summary are unaffected.

Not verified: the layouts were not run where this was written; see docs/stages/s1674.md.
