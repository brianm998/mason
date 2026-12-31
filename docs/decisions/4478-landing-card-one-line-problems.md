# 4478: a Landing project card says each problem on one line

Context: a card drew settings, freezes of several lines, a "develop red" line naming every fix
task and a column of idle projects (task 4284, Swift and iOS monitors).

Decision:

- A problem is one line on the card and in full on the project's queue page and on hover.
- Settings are not a problem: they are on the queue page, and only a settings error is on the card.
- A hold equal to `frozen: <reason>` of a freeze on the card is not shown.
- The card's title opens the queue page, so it is reachable with nothing waiting.
- Idle projects (nothing landing or queued, no debt, no freeze) are one line, not a card.
