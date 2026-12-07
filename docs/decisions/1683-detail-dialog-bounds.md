# 1683: Bound and scroll the notification "?" dialog

Decision: fix it in the monitor, not the daemon text. Splitting a comma list is a heuristic, so it
applies only to a list of four or more items after a ": ". The daemon's sentences stay as they are
so older monitors and `mason status` keep working. Rejected: changing `waiting_sentence` to a
multi-line text (breaks older monitors' one-line rows).
