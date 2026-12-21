# 3222: a fix task for a fixed red is moot

Decided: the evidence that a red is already fixed is a recorded green baseline at a descendant of the red's
base, not the ledger lift (which has no commit). The filers ask one helper, `fix_moot::known_fixed`, and a
sweep closes open tasks. A queued or exploring task is cancelled; a developing one is only told, so its agent
decides. Alternatives dropped: hooking each of the six `ledger_lift` callers (none knows the base commit).
