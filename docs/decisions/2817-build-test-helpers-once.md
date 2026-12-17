# 2817: build the test helper binaries once, in the suite's build step

`bin()` and `step_host_bin()` ran `cargo build` inside the test process, hiding the build from the
suite and from the coverage map. `scripts/build-test-helpers.sh` now builds them after `--no-run`
(only when the package flags select the workspace, `mason-daemon` or `mason-adapters`), and the
suite's test commands start with `MASON_TEST_HELPERS_BUILT=1`. Without the flag (tests run by hand)
the nested build stays. Trust: `.mason/mason.toml` is protected and needs the owner's approval; it
adds a build step and removes no test or check.
