# 1972: declare the fast tier on cargo-workspace

Status: accepted, pending owner approval of the protected `.mason/mason.toml` edit.

Skipped batches ran no tests because no suite declared `fast_command`. We declare it on
`cargo-workspace` as `{project_test} --lib --bins` with the report-time runner (the set of
`cargo-unit`). Alternatives: narrowing by `{packages}` (not supported by `fast_command`); adding
integration targets (too slow for a tier meant to be minutes). `{project_test}` is now expanded in
`fast_command`. The run time was not measured. The full run stays owed under the skip debts.
