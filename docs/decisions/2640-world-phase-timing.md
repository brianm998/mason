# Decision: world phase timing is opt-in stderr lines

- Opt-in (`MASON_WORLD_PHASES=1`, read once) so a passing test's log is unchanged.
- Written to the process's stderr, as `mason-world-wait`, so output capture does not hide them.
- Tests check the switch and format through a pure function; none asserts on elapsed time.
- No recommendation yet: the measuring runs need the variable in the suites' environment (see
  docs/stages/s2887.md). The fix is filed after the numbers exist.
