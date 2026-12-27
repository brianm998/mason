# 2429: Windows compile check in the landing batch

Context: Unix-only code kept landing and breaking Windows CI and the release (#2648).

Decision: the landing `clients` tier (a new tier name is never run, `unrun_tier_problems`) runs `cargo check --workspace --all-targets` on a native
windows-2022 runner, once per batch, selected for `crates/**` and Cargo manifest changes. A native
runner was chosen over `--target x86_64-pc-windows-gnu` on ubuntu because it sees MSVC-specific
errors and needs no mingw setup. The two were not measured against each other; if Windows minutes
cost too much, switch the suite to the cross target.

Amended by #3982 (2026-12-26): the suite runs `cargo clippy --workspace --all-targets -- -D warnings`, as ci.yml's `windows` job does, so a Windows-only lint no longer passes landing.

Not verified: runner time, and blame of a red run (it follows the landing ladder).
