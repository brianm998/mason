# 3101: a started build job counts as a run being worked

Decision: the move of an unpicked run to a node looks at the `build` job as well as the `run`
jobs. A running build means no move and no pickup timeout; a build that has run means no move.
A step is moved at most twice; the count lives in memory.

Why: the cold build takes longer than `queued_move_after`, and cancelling it split the suite and
looped. Why not persist the count: a restart then allows two more moves, a bounded cost, and the
store has no place for it yet.
