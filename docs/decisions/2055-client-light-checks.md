# 2055: Client changes get `build` and `unit` checks and the submit gate builds them

Status: proposed (owner approves `.mason/**`)

Swift-client tasks were sent back five times for a red `swift-clients` suite, because `run_check build` and `unit` selected only cargo suites and the submit gate never compiled client code. `.mason/mason.toml` now has `swift-build`, `swift-unit`, `compose-build` and `compose-unit` (`check = "build"` / `"unit"`, level `check`, bound to nothing, so the test step and landing do not run them), routed from `clients/swift/**`, `clients/compose/**`, `clients/features.toml`, `clients/tokens.toml` and `schemas/**`. `crates/**` still names only the cargo ones, so a cargo-only change waits for no Mac.

The submit gate listed the `build`/`unit` suites but `gate_view` kept only suites of the test step, so it never ran them (cargo-build included). `gate_view` now also takes the project's `build`/`unit` check suites among the gate's names and binds them to development under a level of their own, as `check_view` does. A cargo change therefore now also gets `cargo-build` and `cargo-unit` at the gate.

`scripts/exit/s1718.sh` counted suites with a `check` key and expected one per kind; it now looks at the `cargo-` ones.

Not verified: the Swift and Gradle commands were not run; `swift-unit` filters to `MonitorCoreTests` and `compose-unit` to the `:core` module as the task said.
