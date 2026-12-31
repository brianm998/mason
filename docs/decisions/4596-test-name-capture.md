# 4596: a libtest result belongs to the last unresolved test name

**Rule.** CI takes passing test names from libtest output (decision 2751). libtest writes a name and
its result separately, and a test process's stderr can land between them. `scripts/test-names.sh`
therefore attaches a line that is only `ok`, `FAILED` or `ignored` to the last `test NAME ... ` still
waiting for one, ignoring the lines between. A new `test` line, `running N tests` or `test result:`
ends the wait.

**Why not quieten the harness.** libtest captures a passing test's output, so `mason-world-wait`
writes to the process's stderr on purpose.
