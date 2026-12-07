# 1740: The exit-scripts follow-up runs only what is left

Two tasks failed three rounds each on time, because retrying about 16 reds and settling deferred
scripts ran the whole 686-script selection again.

**Decision.** Retries and the follow-up run name their scripts (`MASON_EXIT_ONLY`). A red or
not-run script is retried once, in that list; red twice is red, red then green is flaky. The
rerun command is made in code for exit-scripts suites and not as a `rerun` template, which would
turn on other paths. A base run's worktree is kept while a live host holds it; a second caller
attaches to that host.

**Trust.** `crates/daemon/src/suites.rs` is protected (verdict logic): needed so that the
follow-up and the retry stop re-running the whole selection. `base_red.rs` is not protected.

**Not verified.** No full test-step integration run; `profile` was not run against a fake host.
