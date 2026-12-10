# 2083: the CI-log reader skips a failing test's captured output

Context: #2282, "a::b fails on 7d00abe88f". `a::b` is not a test; it is fixture text a failing
test printed (see 1602). The regex parser and `failing_tests` already skip
`---- NAME stdout ----` blocks; `ci_watch::signatures` did not.

Decision: `signatures` applies the same block rule (open at `---- NAME stdout ----`, close at
`failures:`, the next `---- ` header or `test result:`). Lines inside a block give no signature
of any kind.

Doc-test result lines are left as they are: their name is the whole
`path - item (line N)` text, which never equals a libtest path, and dropping them would hide a
real failing doc test.
