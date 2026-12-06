# 1708: the `build` and `unit` check suites are declared in MASON's own definition

Status: accepted (follow-up of decision 1636, owner approved the edit of `.mason/mason.toml`).

Decision: `.mason/mason.toml` declares `[suite.cargo-build]` (`check = "build"`) and `[suite.cargo-unit]` (`check = "unit"`), both at level `check`, which no `[binding.*]` names. They are named in the `[impact]` lines for `crates/**`, `Cargo.*` and `rust-toolchain.toml`, and not in `[step.test] suites`.

Why: decision 1636 gave `run_check` the names `build` and `unit`, but a project that declares no suite with a `check` key answers "unknown check", so every develop agent fell back to the full `tests` check. The follow-up was held back only until the daemon that reads the key was running (b3ce8878f and later).

Alternatives: sharding `cargo-unit` like `cargo-workspace` was left out; a narrowed unit run is small, and a pick that is the whole workspace is rare and runs on one runner. Per-test times (`--report-time`) are kept so the numbers stay comparable.

Consequence: the two names exist for this project. They run on the `test-small` lane, keep no greens, and cannot be selected by a `tests` check, the test step or landing, because their level is bound to nothing and no step or tier lists them.
