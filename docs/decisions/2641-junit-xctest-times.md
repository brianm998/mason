# 2641: JUnit and XCTest parsers keep each test's time

Decision: `junit()` and `xctest_line()` fill `Case.ms` from the `time` attribute and the trailing `(N seconds)`. A missing, non-finite or negative value leaves `ms` at `None`; a skipped JUnit case keeps none. Statuses and names are unchanged; no store or `record_test_times` change.
