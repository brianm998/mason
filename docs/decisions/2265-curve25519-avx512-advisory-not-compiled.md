# 2265: ignore RUSTSEC-2026-0620 (curve25519-dalek AVX-512) in cargo-deny

Decision: `deny.toml` ignores RUSTSEC-2026-0620 with a reason; nothing else changes.

Reachability: the advisory covers 4.0.0-4.1.3 only on nightly with the AVX-512 backend selected at
runtime, and 5.0.0. Our curve25519-dalek 4.1.3 comes only from spake2 0.4.0
(`crates/daemon/Cargo.toml:51`, used in `node_pake.rs`), which pins `^4`. The repo builds on stable
1.96.0 (`rust-toolchain.toml:3`) and sets no `curve25519_dalek_backend` cfg, target-cpu or avx512
target feature, so the vulnerable backend is not compiled in.

Alternatives rejected: bumping spake2 (no release unpins `^4` here); forking curve25519-dalek;
swapping the PAKE crate (larger change, separate task).

Revisit when spake2 moves off curve25519-dalek 4.x.
