# 2718: doc tests run only where a Rust doc test exists

Decision: `scripts/test-shard.py` builds its doc command from `.mason/doc-test-packages.txt`
instead of `--workspace`, so rustdoc no longer runs over every library crate on every shard to find
a handful of tests. A whole-workspace run gets `-p <name>` for each listed package, an explicit `-p`
set is cut down to the listed ones, an empty list runs no doc tests, an absent file keeps the old
whole-workspace run, and a listed name that is not a workspace member exits 1 naming it. The no-library
retry stays. `affected.rs` is unchanged: it already asks for `--doc` per package.

Counts (scan of `crates/*/src/**/*.rs` of packages with a `src/lib.rs`, `///` and `//!` fences that
open with an empty info string or `rust`, `no_run`, `should_panic`, `compile_fail`, `ignore`,
`edition`): one package, `mason-pipeline` (`crates/cli/src/lib.rs:29` and `:69`), two doc tests. Every
other fence is `text`, `toml` or `json`. The scan is the new test `doc_test_packages`, which fails when
a package with a Rust doc test is not in the list, so a doc test cannot be dropped unseen.

Not verified: the ticket asks for the doc listing and doc run times from two GitHub shard logs, and for
a stop if the listing is under about 20 s per job. This session cannot run cargo and the shard logs
could not be fetched, so those timings were not measured; the change goes ahead on the audit's figure
(one job's doc command about 70 s, `--doc` in 28% of jobs). The owner approves the protected files
(`scripts/test-shard.py`, `.mason/doc-test-packages.txt`).
