# 4107 — Count suite progress in its declared unit

A suite may set `unit = "files"` or another display unit. The default is `"tests"` so existing definitions keep their labels. The parser still judges the same result lines and enforces the same minimum.

When any suite counts tests, only those suites contribute to the completed and expected test counts. Without tests, a step can still show progress in its first available unit, summing only matching counts. The daemon keeps each suite's own figure so clients need no list of file scans.
