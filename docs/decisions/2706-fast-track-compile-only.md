# 2706: the fast track keeps compile-only checks

Status: accepted (owner asked: the fast track keeps "linting and compilation" as the real checks).

A suite key `compile_only` marks a suite that builds and runs no test. A `tests:all` debt skips test suites only. Alternative: a separate fast-track suite list; dropped because the definition already knows which suites compile. The key is a protected-file change (suites.rs, mason.toml, landing.toml, crates/definition). See docs/stages/s2954.md for what was not verified.
