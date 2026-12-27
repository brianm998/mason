# 3821. `test_greens` is stored as ids (#3976)

## Context

`test_greens` and its indexes were about 3.0 GB of a 4.2 GB `store.db`: every row repeated the
project, the definition hash, the tree, the host kind and the full test name, in the table and
again in the primary-key index. The owner decided on 2026-12-25 to keep the 14 days of history
and change only how it is stored.

## Decision

- Each (project, def_hash, tree, host_kind) is one row of `test_green_keys`, each test name one row
  of `test_green_names`, and `test_greens` is a `WITHOUT ROWID` table of their ids.
- Both id tables hold `last_ms`, the newest `at_ms` of the greens that name the id. It moves only
  when a green is inserted, so an id past the 14 days has no green left and is pruned by comparing
  one column. No index on `name_id` is needed to find unused names.
- The migration runs inside the takeover, not in batches afterwards, so no reader ever sees half of
  the rows.
- No `VACUUM`: the live file keeps its size and reuses the free pages.

## Consequences

A later way to delete greens (other than by age) must also remove the ids it leaves unused, since
pruning by `last_ms` would only find them after 14 days.
