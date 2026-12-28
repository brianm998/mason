# 2843: a too-long narrowed command runs the suite whole

Decision: bound the narrowed command at 96 KiB (margin under the 128 KiB single-argument cap)
and run the suite whole above it.

Amended by #3934: every caller that makes a command of a narrowed pick (`run_check`, `mason
check`, the test step, the landing batch and its re-check, the run after reused targets are left
out) first fits the pick to the bound. While the command, build or shard command is over it, the
group with the longest list of test names becomes its whole test target. That runs a superset of
the pick. The suite runs whole only when the pick still does not fit.

Why not write the groups to a script file: that needs an edit to `mason-run.yml`, a gates
file; left as an owner option. Running whole is already the path for picks that reach everything.
