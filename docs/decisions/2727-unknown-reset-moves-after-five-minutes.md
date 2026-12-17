# 2727: unknown reset time moves after 5 minutes

A wait with no reset time has no end in sight, so waiting the full `move_after` gains nothing.
It moves after `min(move_after, 5 min)` when another account accepts. Known resets keep the full
span (they may be soon). `auto_due` is unchanged; `auto_due_for` is new.
