# 3187: task priority on the Swift monitor

Decision: use `TaskRow.priority` only; the "warm" colour is the existing `slow` token (no new colour);
Normal is shown from size M so the common case stays quiet; the menu is gated by `can_set_priority`
and `canAct`, and the page waits for the daemon's update instead of keeping an optimistic value.
