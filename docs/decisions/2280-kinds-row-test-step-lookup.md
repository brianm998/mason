# 2280: the kinds-row test looks its step up by text

The test is stale, not the migration, so only the test changes. A pre-step version computed
from `SCHEMA_VERSION` breaks whenever a step is appended; `step_containing` does not.
`owner_kinds.rs` and `store.rs` carry the same offset but do not depend on the kinds row,
so they are left alone.
