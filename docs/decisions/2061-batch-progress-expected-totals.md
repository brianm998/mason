# 2061: a narrowed landing batch's expected total, and the overcount warning

Status: accepted (#2258, stage s2286).

- A narrowed batch suite's expected total is summed from recorded per-executable test counts (`passed + failed + filtered out` of each `test result:` line), with filtered groups counted from recorded test names. Reason: test names carry no target, and target times carry no counts; the filtered-out figure gives an executable's full size from any run, narrowed or not.
- The counts and each batch's per-suite plan are kept in the store's `meta` table, not a new table. Reason: display-only data with no query needs; a migration would shift the tests that migrate to `SCHEMA_VERSION - N`.
- An expected total is kept when the count passes it. A count past the whole suite's `suite_size` at all, or past a selection's expectation by more than a tenth (at least 20), is a warning on the batch (`warn` severity, no new badge kind). Reason: the overcount in batch #1384 was hidden by dropping the total.
- `group k of N` comes from cargo's one `Finished … target(s) in` line per `cargo test`, not from a marker added to the command. Reason: the command text is part of the run key and of tests that pin its shape.
- Display only: none of this decides a verdict.
