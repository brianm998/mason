# 4264. A Codex reset given as a time alone

Codex's 5-hour limit message can name only a clock time (`try again at 10:12 PM.`).

- It is read as the host's local time, at its next occurrence after now.
- A time at most 10 minutes past is the reset that has just come: the reset stays unknown and the
  ordinary retry applies, instead of a hold of almost a day.
- The rule lives in the Codex adapter. `reset_text::parse` still resolves no time without a UTC
  zone (decision 0049); Codex differs because it prints the local time of the host it runs on.

A time more than 10 minutes past is taken as tomorrow's, so a message read that late would hold
for most of a day.
