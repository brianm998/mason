# 2431: delete batch 1 removes no names

Status: accepted (owner confirmed N = 0, M = 0).

## Context
The census marks no row `delete`. The candidates (27 config rows with set-by "unknown (no key literal)", 59 rows "not set in the tree") may be set outside the tree.

## Decision
Delete nothing. Record the result in `docs/config/plan.md` section 5. The census is unchanged.

## Consequences
The M = 43 target of the plan rests on the `make test-only` rows, not on deletion. A later task may delete a name once its reader or setter is shown to be absent.
