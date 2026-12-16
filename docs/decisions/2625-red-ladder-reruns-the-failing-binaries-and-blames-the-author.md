# 2625: the red ladder reruns the failing binaries, and blames a test's one author

Status: approved by the owner (verdict logic in `crates/daemon/src/landing.rs`, a protected file).
Amends 0685 (rerun and bisect a red batch on its failing tests) and its rule that a green
filtered rerun is confirmed by the whole rerun.

**Decision.**

1. *Confirmation by binary.* In `rerun-failed`, when the failing tests pass alone, the batch is
   confirmed by a rerun of only the cargo test binaries that held them, each with all its tests,
   in parallel and under normal load (`b{batch}-r{round}xb`), not by the whole suite. The
   binaries come from cargo's `error: test failed, to rerun pass ...` lines in the first run's
   logs (`cargo_targets::binaries_of`); `--workspace` is dropped when packages are named; the
   suite runs as one (its shards are for the whole command). Every other binary of the first
   run passed on the same tree, because the run reached its end and its log has no failure line
   for them, and that is credited. The batch note says `green on rerun of binaries` and names
   them. The whole rerun stays for anything this cannot do exactly: a suite that is not a plain
   `cargo test` command or that stops at its first failing binary, a time-out or unfinished
   test in the first run, a test whose binary the logs do not name, a doc test, a command that
   selects targets already. A red narrow rerun goes down the ladder as a red whole rerun does.
2. *Narrow search runs.* `blame-by-impact` runs each subset on the failing tests alone, as the
   bisect does, where the red run named them and the suite has a `rerun` template, instead of
   the red suites whole. (`fix-forward`'s base check already did.)
3. *`blame-by-author`.* A new rung. When every failing test is a Rust function that exactly one
   member's diff against the batch base adds, in a file whose module path begins the test's, and
   that the base does not define in such a file, that member is sent back at once with the test
   names and the panic line, and the rest is verified again as after any blame. No other member
   may touch the file. Zero or several candidates, a test the base has, a doc test or script
   id, or any git read that fails: no answer, and the next rung runs. The verdict is recorded
   on the batch's red tests (suspect with the evidence, then parked on the author). The rung
   may stand before `fix` in the ladder.

**Why.** Batch #1590 (2026-12-15) had one red test, added by one member. The ladder ran the whole
cargo workspace on GitHub, the test alone twice, the base alone, the whole suite again on marmot
(23 min, 6207 tests), and began another, over an hour. A whole-suite run happens once per
round now (the first); the rest is the failing tests and their binaries.

**Kept.** Nothing lands on a filtered run alone: a green needs the failing binaries whole. The
first run's greens in other binaries are the proof for those binaries, as they already were for
the batch's other tiers. A narrow-rerun green is recorded as a rerun in the red-test record.

**Cost.** A test in an unrerun binary that only fails when another binary has run before it (a
shared machine resource, an order dependence between binaries) is not seen by the narrow rerun;
the nightly full test is the backstop. Authorship blame trusts that a new test failing is its
author's to fix, even if another member's change broke it; the author is told which test and
why, and the others land.

**Not changed.** The fix rung's verification of its own commit, and the whole first run of a
round, stay whole. `.mason/landing.toml` does not list `blame-by-author`: the owner adds it
after the daemon that knows the rung is live (an older daemon refuses an unknown rung).
