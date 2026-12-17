# 2763: lint runs cargo-deny as a plain step

Decision: install cargo-deny 0.22.1 as a prebuilt binary and run it directly.

Alternatives: keep the Docker action with a registry login secret (needs a secret and
still hits limits); `cargo install` (too slow for the 10-minute lint timeout).
