# 3133: every red project problem gets a strong-tier diagnosis, and the owner picks the route

Status: accepted (owner, 2026-12-19, in the task).

Failed and stuck tasks have their own recovery; project problems (a failed release build, a red
base, a freeze, a red batch) had nobody looking. One session per problem key now starts by
itself (cap `problems_per_day`, 6, apart from cause diagnoses) or on the Fix button (past the
cap), at the `strong` tier of the running account's provider, and ends in a card.

A card with no task lives on a diagnosis row of task 0 with `args.kind = "problem"`: no new
table, and the existing readers skip it because they look up tasks.

Code changes are one action, `fix`, with parts and a route hint; the owner chooses the route
when answering. `tasks` waits in the develop queue; `deep` and `strong` start develop at once
(`Daemon::admit_now`) with the tier's model as a task override. The pipeline's later steps are
unchanged, so nothing is landed by a side road. The route is the owner's choice, so the
in-flight cap and the develop queue do not apply to it.

`builtin_diagnose` is the `strong` tier for every provider that maps it, so no code names a
model family. The review kept its own pair because its cost was not part of this decision.

Amended 2026-12-22 by decision 3510: for a red base, the recommended option is applied without
asking when it is a rerun or a code fix. "The owner picks" still holds for every other card.
