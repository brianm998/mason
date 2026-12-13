# 2288: guard the single cargo-deny ignore

Decision: keep the existing RUSTSEC-2026-0620 ignore (decision 2265) unchanged and guard it with an exit test: exactly one ignore, non-empty reason, toolchain channel not nightly. The ignore is safe only on stable, so a move to nightly must fail the test.
