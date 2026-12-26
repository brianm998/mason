# 3484: a slow exit script is deleted only when another check makes each of its checks

**Context.** The 40 slowest exit scripts took 3.2 h of the full run. Many only ran cargo tests
the cargo-workspace suite runs too, often with a doc-file check beside them.

**Decision.**
- A script that only built and ran cargo tests is deleted. Its other checks move to
  `it::test_targets`, or were already made elsewhere (the Windows CI build for `s1044`).
- A script with its own real-binary checks keeps them, and skips its cargo lines when
  `MASON_TESTS_ALREADY_RAN` is set (the #1291 rule).
- Repetition (`s99`) and timing medians (`s11`) stay: no cargo test makes those checks.

**Rejected.**
- Rows in `lint.toml` for the file checks: the table is read from the base while the test list is
  read from the tree, so a new row is red until it lands.
- Merging `s706`, `s748` and `s777`: their time is the build, not the fixture.
