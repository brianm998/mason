# 2833: the daemon names what a task waits on; clients fade the card

Context: all queued cards shared one colour whether they were ready or stuck.

Decision: add `TaskRow.waiting_on` (daemon-decided, so clients never parse sentences) and fade the
card background to 45% saturation, keeping hue and lightness for text contrast. The fade is never
the only cue: the spoken label and hover panel say why.

Consequences: an `--after` blocker alone does not fade a card (the graph edge shows it). A new
additive proto field; older clients ignore it.
