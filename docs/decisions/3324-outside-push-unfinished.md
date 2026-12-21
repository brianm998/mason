# 3324 — Retry an unfinished outside push on the next watch pass

The exit runner can return failure after listing only scripts it never started.
The suite runner already continues while the remaining count decreases. Running
the whole selection again immediately wastes a checkout and can turn missing
evidence into urgent base repairs.

Use the shared OverRun classification for a nonempty set of failed suites.
A timeout or unfinished entry excuses a suite only when it has no failing tests.
Keep a separate unfinished flag on the outside result so it cannot clear a
previous alert as green or raise a new one as red. Keep the last judged tip and
the existing grace timestamp. A later pass can retry the same range or include
it when the base advances. A persistent timeout may therefore cost repeated
watch passes. This uses the watch's existing in-memory lifetime and adds no
durable debt records.

If a genuine failure remains, apply the normal red ladder and restrict each
ledger entry and fix task to the failing suite's notes. An unnamed build
failure without a timeout still counts.
