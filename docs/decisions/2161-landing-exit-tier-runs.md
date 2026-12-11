# 2161: the landing exit tier runs on every non-docs batch

The `exit` tier of `.mason/landing.toml` was read only by `after_suites` (`verify = "after"`), so
under direct landing `exit-scripts-landing` never ran and another task's break of an exit script
surfaced only in the nightly full test.

Decision: `suites_for` appends the `exit` tier's suites (when defined) after impact selection,
unless the union is docs only. Impact selection is bypassed because the suite selects scripts
itself. `mason doctor` now warns of tiers no landing code reads.

Cost: unmeasured. If `run-changed-exit-scripts.sh` proves long on a daemon change, cap or narrow
it like the test step's exit-scripts suite. Touches `crates/daemon/src/landing.rs` (PROTECTED); it
adds a check and weakens nothing; owner approval is needed.
