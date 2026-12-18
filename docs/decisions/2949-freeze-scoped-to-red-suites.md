# 2949: a base-red freeze holds the tasks that reach the red suites

After #3020 a base-excused batch lands, but the freeze still held every other task until the fix
landed. A base-red freeze now holds a task only when its impact pick contains a suite whose latest
baseline names red tests (`held_by_freeze` in `landing.rs`). The fix task always passes. Freezes of
other sources (post-land, CI), tasks with an empty pick and a freeze with no red baseline hold
everything as before. Granularity is the suite, the finest the footprint carries.
`landing.rs` is protected; the task asked for this change and needs the owner's approval.
