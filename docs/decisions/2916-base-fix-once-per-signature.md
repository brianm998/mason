# 2916: one base-fix task per red signature

Summary: a red is identified by its check and first error; later batches add evidence to the open fix task, one task per red CI run, and docs-only fixes skip cargo.

One lint red produced two urgent fix tasks and one red CI run produced one per job shard. Each took
runners first in line and ran all cargo tests for a docs-only change. The signature already exists
as the `basered` title, so it is reused rather than a new key. Matching on the first error means two
different errors of the same check stay two tasks. A run is the unit for CI reds, so jobs with
different errors join one ticket and are listed on it. Only the docs-only case skips cargo; a code
fix keeps its pick, because the red check plus impact pick for code changes is not changed here.
