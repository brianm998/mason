# 1561: cargo-only lines are grouped by target selection

Status: accepted

Each marked script's `cargo test` line was its own cargo call, so ~45 calls could each rebuild. Lines with the same words other than test filters now share one call with the union of the filters (libtest ORs them). Per-script results stay: a filter counts when a `test NAME ... ok` line contains it. Any red or unmatched filter re-runs the group line by line, so the failing script is still named. Lines that cannot be parsed safely (quotes, flags after `--`) run alone. Passing the suite's flags was left out: it needs `suites.rs`, which waits for the owner.
