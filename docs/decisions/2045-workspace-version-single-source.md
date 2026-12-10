# 2045: the workspace version is the single version source

## Decision

Only `[workspace.package] version` in the root Cargo.toml (and Cargo.lock) holds the version. Internal path dependencies are plain `{ path = ... }`; all crates are `publish = false` and there is no cargo-hakari config, so no exception is needed. The release train then edits one file.

## Trust

No protected paths.

## Tests

`scripts/tests/workspace-version.sh`, run by `scripts/exit/s2270.sh`. No timing assertions.
