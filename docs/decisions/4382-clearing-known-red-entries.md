# 4382: known-red entries are cleared once their fix lands or is canceled

An entry excuses a real break for as long as it stays, so MASON now clears its own entries by
proof. Only a passing run removes one; none is added by this change.

- A `mason:exhausted` entry is MASON's own ledger entry (source `exhausted`, with its fix task),
  not an owner's quarantine. It excuses by name as before, and still does not count toward
  `known_red_max`. It is re-run once its fix lands, lifted by a pass, and gets the next fix when
  still red. It now also appears in `mason quarantine`'s known-red list and, after a week with
  no moving fix, in the stale-entry alert.
- A base or exhausted entry whose fix task was **canceled** is owed one re-run, as if it had
  landed, where its suite is still in the definition. A red one files a fix naming the canceled
  task. Cancel alone never lifts it, and such an entry still counts toward the ceiling (the
  `ledger_rerun_grace` exemption stays for landed fixes only).
- An automatic flaky quarantine whose task was canceled goes on probation like a landed one.
  Only flakes after the cancel end that probation.
- A quarantine a person added is never re-run or lifted by any of this.

Trade-off: no reason for the cancel is read. The passes are the proof.
