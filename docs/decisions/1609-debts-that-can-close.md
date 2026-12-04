# 1609: debts that can close

Status: proposed (protected file: waits for the owner).

## Decision

1. A CI debt is judged by runs on its own ref, started after the ref's newest earlier run. Other branches', workflows' and earlier attempts' runs of the same commit do not count. The landing batch's reading stays as it was.
2. A tried CI debt is picked again after `debt_red_backoff`, as suite debts are.
3. An open debt closes as moot, with `how` starting `moot:` and `last_result` `moot`, when its step is not the Test step, or when its task is canceled, no landing was ever recorded for it and its branch is not on the base. Moot is not proof: it is kept apart from the paid rows by `how`.
4. A canceled task whose commit is on the base keeps its debts until proven. Existing paid and waived rows are not rewritten.

## Why

Without 1 a good run never pays when the base tip has any other failed or cancelled run. Without 2 one red ends a CI debt. Without 3 debts that nothing can pay stay owed forever, and a revived task cannot carry a skip because a skip acts only while its debt is open.

## Not decided

Settling a `ci:` debt from a later green base run with no new dispatch.
