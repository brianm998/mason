# 2814: changes to test selection wait for the owner

A selection miss lets unverified code land. The files that decide which tests prove a change
(`affected.rs`, `covmap.rs`, `covtext.rs`, `scope.rs`, `exitcov.rs`, `exitcov_job.rs`,
`definition_selection.rs` in `crates/daemon/src/`) are now in `PROTECTED`, by exact path, with the
reason "verdict logic: test selection (what proves a change)". Like changes to suites, any later
edit to them is held for owner approval. Adds protected paths, removes none: needs owner approval.
Not verified: that the tasks listed as in flight at filing have landed before this one.
