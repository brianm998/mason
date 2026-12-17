# 2843: a too-long narrowed command runs the suite whole

Decision: bound the narrowed command at 96 KiB (margin under the 128 KiB single-argument cap)
and run the suite whole above it.

Why not write the groups to a script file: that needs an edit to `mason-run.yml`, a gates
file; left as an owner option. Running whole is already the path for picks that reach everything.
