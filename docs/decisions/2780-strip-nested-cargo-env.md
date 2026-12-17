# 2780: strip the cargo test variables from nested cargo builds

Decision: test helpers that run `cargo build` remove `CARGO_MANIFEST_DIR`, `CARGO_MANIFEST_PATH`, `CARGO_PKG_*`, `CARGO_BIN_*`, `CARGO_CRATE_NAME`, `CARGO_PRIMARY_PACKAGE`, `CARGO_TARGET_TMPDIR` and `RUSTC_BOOTSTRAP`, and keep the rest (`CARGO`, `CARGO_HOME`, `CARGO_TARGET_DIR`, `CARGO_BUILD_*`).

Why: `ring`'s build script declares `rerun-if-env-changed` for two of them, so the nested build rebuilt the crates above `ring`, and the next outer build rebuilt them back. A stopgap until the helper binaries are built once before the tests (audit item F3).
