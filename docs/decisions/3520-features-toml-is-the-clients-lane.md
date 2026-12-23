# 3520: client-conformance does not put a task in the Rust lane

Status: accepted (stage s3767). Amends 2524's list of suites.

`client-conformance` is started through cargo but runs only the client file checks (`features`, `tokens --check`, `mascot --check`), no cargo test. Counting it put every client task that updated `clients/features.toml` in the Rust lane.

Decision: `CARGO_SUITES` lists the suites that prove Rust code: cargo-workspace, cargo-build, cargo-unit, clippy and fmt.

Consequence: client code plus `features.toml` lands in the clients lane. The same suites run for the same files. Paths that also select `cargo-workspace` (`crates/conformance/**`, the token and mascot files) stay in the Rust lane.
