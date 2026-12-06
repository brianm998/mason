# 1663: known resolvers merge append-only files at the fold and at landing

Decision: a landing file's `[resolve]` table lists globs for `migrations`, `sorted_lines`, `append_lines` and `json_union`. A conflicted file matching one is merged by `crates/landing/src/resolve.rs` (or `jsonunion`) at the test-step fold, the pull-request fold and the batch merge. A result that loses a line either side added is refused and the conflict goes on as before.

Why: conflicts in files where every task appends (migrations, `pub mod` lists) sent about 0.21 of landings back to develop, and each round holds a model slot and reruns checks.

Consequences: lists that grow at one point keep the base's additions first. The lock file is merged the same way, not regenerated. A merge session for what remains, the #1286 audit on every resolution and test narrowing after a resolution are left for a follow-up (see docs/stages/s1673.md).
