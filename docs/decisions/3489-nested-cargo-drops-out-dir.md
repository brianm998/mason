# 3489: nested cargo builds in tests also drop OUT_DIR

Decision: the test helpers that run `cargo build` remove `OUT_DIR` with the variables of decision 2780.

Why: cargo sets it for the tests of a package with a build script, and `ring`'s build script watches it. A nested build that kept it made the next cargo call recompile `ring` and everything above it.
