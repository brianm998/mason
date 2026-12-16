# 2748: Fold queued clusters and crowded pool cells in the board layout

The folds are decided in `place_board`, so the lanes shrink with them, not drawn over afterwards. A
fold's key is its first member's id: the card cannot collide with a real card, and the key is stable
while the owner opens and closes it. The daemon sends every fold with an `open` flag, so a client
that shows an open fold's members can still draw the control that folds it again. Client drawing is
left to follow-up tasks.
