# 1705: a dispatched run holds its units until its record ends

Decision: the broker counts the runner units of every GitHub run whose record says `dispatched=1 completed=0`, under the check's label, adopting them when no lease or earlier adoption does.

Why: GitHub starts queued jobs from its own queue, so a dispatched run no one counted passed the test steps waiting in MASON's ranked line (2026-12-06, five develop checks). Counting at replay and by a periodic reconcile keeps the count honest even if a future path forgets.

Alternatives: queueing the replayed call for new units (it waits while its run is out; rejected); refusing every push with an empty grant (breaks local-node and test paths; logged instead).

Not verified: see docs/stages/s1715.md.
