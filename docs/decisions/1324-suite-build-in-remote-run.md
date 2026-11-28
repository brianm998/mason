# 1324: a suite's build is part of its remote run

Decision: for a suite whose run goes to GitHub or a node, the build is the first part of that
run (`RunSpec.build`) instead of a run of its own. A build failure is reported as the build's
red with its log tail, as before. Local runs keep the compile-then-test split.

Why: 510 extra `-build` runs in 3 days (about 24 runner-hours plus queue waits), and the test
run recompiled on another runner anyway. No protected path changed.
