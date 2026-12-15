# 2653: Files cargo tests read select the cargo suite

Status: accepted (testing audit 2026-12-14, item A4).

A change to a file a cargo test reads must run that test. `[impact]` mapped several such files to no cargo suite. They now map to `cargo-workspace`, and a test scanning the sources keeps it so. `clients/features.toml` is left alone (item A7).
