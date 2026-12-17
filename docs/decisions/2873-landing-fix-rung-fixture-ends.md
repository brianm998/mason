# 2873: the landing_fix_rung hang script ends on the fixture's teardown

Decision: replace the fixture's `exec sleep 600` with a one-second loop that exits when the
`hang` file disappears with the fixture tree. Tests only; no trust path. Alternative rejected:
a daemon change in suites.rs (PROTECTED) before the cause is proven. Unverified: the original hang
was not reproduced.
