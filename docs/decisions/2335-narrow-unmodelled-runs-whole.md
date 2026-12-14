# 2335: what the coverage map cannot follow runs whole

Status: proposed. Supersedes rule 3 of decision 1656 and rules 3 and 4 of decision 1658. Touches no `PROTECTED` path.

Decision: a change the coverage map cannot follow no longer selects nothing.

- `covtext::compare` reports `decls` (a `mod`, `use`, `pub use` or `extern crate` line, or an attribute right above one, was added, removed or changed) and `unmodelled` (a changed `macro_rules!`). `is_nothing` is false for both. Comments and blank lines stay nothing.
- `affected::select_inner`: a file owned by a test target runs that target whole; any other `src/` file of a package, and a new `.rs` file under `src/`, runs the package whole with its dependents' test targets (the rule 5 path used for `Cargo.toml`). The reason names the cause.
- Left as they were: a new module line in a directory target's `main.rs` (the new module runs by its name, `mods_added_only`), a new file in a test target, and the file-wide pick for `impl` headers, trait definitions and derives.
- `exitcov::select`: a hunk with `mod`/`use` lines and an added `.rs` file under `crates/<c>/` pick every script whose entry touches or reads a file of that crate or its dependents. `trivial_hunk` is true only for comment and blank lines.

Cost and misses: the replay (#2353) was not run in this change; the added tests and whole targets over seven days of test steps, and the misses, are not measured here. The change widens selection, so it cannot weaken a gate.
