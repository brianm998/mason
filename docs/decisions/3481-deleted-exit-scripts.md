# 3481: a deleted exit script clears its known-red entry and owed lines

**Context.** A ledger re-run of a script that is gone runs nothing and names no failing test, so the
entry stayed and counted toward the landing freeze. A debt owing only gone scripts ran `NONE` and
came back red.

**Decision.** A script counts as deleted only when it is not in the tree of the base branch's tip
and a first-parent commit of the base deleted it. Then:
- its known-red entries are removed, whoever added them, with a `known_red_lifted` intervention
  saying "script deleted from <base> in <commit>". This happens before a ledger re-run and after a
  landing;
- a debt drops its `exit:` line. With nothing else owed (only the exit suite's own `suite:` line)
  it closes as moot without a run. Otherwise what is left runs, and the exit suite is left out when
  no `exit:` line remains, never run whole.

**Why this is safe.** A red is cleared without a green run, but the check no longer exists on the
base, and its deletion already passed the weakening scan or the owner.

**Rejected.** Treating any missing file as deleted: a new script still on a task branch is not on
the base either, and would be cleared before it ever ran there.
