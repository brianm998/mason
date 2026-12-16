# 2695: a checked-in tier manifest for code

Status: manifest contents approved by the owner (testing audit 2026-12-14, item N3); the file is under `.mason/**`.

**Decision.**

1. `.mason/tiers.toml` is the one place that says which code is C0 (integrity), C1 (flow), C2 (features) or C3 (presentation). First matching rule wins, `path::fn` entries first, unmatched is C2.
2. Every PROTECTED path is C0 (tested). Where the draft put a protected path lower (scheduler, resources, `sched.rs`, `crates/landing/src/edit.rs`) or left it out, the manifest moves it to C0.
3. Only the owner edits the file. It is not `PROTECTED` code itself, but it is a `.mason/**` file.
4. Reporting only: the "picked tests by tier" line of a landing suite report and `mason tiers why` read it. No selection, placement or verdict may; tasks N2 and N4 will need their own decision to do so.
5. It is separate from `[plan] hotspots` (files that conflict, not files that matter).
