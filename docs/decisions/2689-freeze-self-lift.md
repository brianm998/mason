# 2689: a known-red freeze lifts itself

Decision: while a project is frozen on known-red entries, its fix tasks pass `max_in_flight`,
its landed fixes' re-runs rank in the landing band, and an entry whose fix landed longer than
`ledger_rerun_grace` ago with the re-run still owed stops counting toward `known_red_max`.

Why: on 2026-12-15 the freeze's own urgent fix sat at the cap while 13 of 21 entries belonged to
landed fixes whose re-runs sat behind task checks.

Kept as it was: a credit never lifts a known-red name (#2912); a failing re-run restores the entry.
