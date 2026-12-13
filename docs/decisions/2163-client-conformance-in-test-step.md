# 2163: The client parity check runs in the test step

Status: accepted (pending owner approval of the `.mason/mason.toml` change).

The check ran only in the landing `lint` tier, so a `[feature.*]` table without a `platform_reason` parked
tasks at landing (seven tasks, eight times in a day). It is now the test-step suite `client-conformance`,
selected by the client TOML files and the conformance crate. `clients/features.toml` stops selecting the
cargo suite, since only the conformance binary reads it. Alternative: add it to `guards`; rejected because
it needs a compile slot and `guards` holds none.
