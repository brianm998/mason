# 3350: a flaky-only repay run is retried, not sent to develop

Status: proposed; `crates/daemon/src/suites/**` is a protected path, so it needs the owner's approval.

A finished repay run that is green on rerun or red only on quarantined tests already pays its debt (d7eb97f779). A cut-off one with the same failures proved too little to pay, yet named nothing a code change could fix, and went to develop.

Decision: it neither pays nor goes to develop. The test step runs it again, twice by default (`MASON_REPAY_FLAKY_RETRIES`), then the task parks. A real failure and a red at the base keep their handling.
