# 1461: a batch asks for the full test that would let it narrow

**Decision.** When the gate keeps batches whole for a reason only a newer full test ends (the
red test has no red jobs on record, or the newest test is older than `full_test_max_age` with
untested commits since), forming a batch asks the full-test schedule for a run of the base tip at
once, at most once per tip, and the batch note says so. This amends 0775 (a full test now has a
fourth trigger, `batch`) and does not change what any batch runs.

**Why.** One red record without jobs, from before s1323, kept every `mason` batch whole for two
days. The nightly and quiet triggers did not run: the queue was never quiet. Nothing told the
schedule that batches were waiting on it.

**Inside the caps.** The run is not forced. The record skip rules, the CI host's own rules, the
runner cap and share (#1280, s1218), and for a `suites` schedule the lease below every task, apply
as they did. So a request can end without a run (the tip is already tested, the changes select no
suite, the host could not be reached); the note gives the schedule's answer to later batches, and
the schedule's own triggers still apply.

**Once per tip.** A test of the tip on record counts, whatever its verdict, including cut off.
Refused requests are remembered in memory only, so a restart may ask again.

**Not asked.** An unticketed red job (a ticket lets batches narrow, not a rerun) and a project
with no full test on record at all (the task names two reasons; that one is left to the schedule).

**Known cost.** A `suites` full test records no red jobs (1313), so while such a schedule stays
red, each new base tip with a batch asks for another run, one at a time.

**Owner approval.** `crates/daemon/src/landing.rs` is protected. The change there adds the call
and its note on the `WholeUntilNewer` answer; both answers still return the whole definition.

**Superseded (owner, 2026-12-08).** Narrowing no longer depends on the last full test: batches narrow by the changed files and measured coverage alone, whatever that test's verdict or age. `narrow_past_red`, `full_test_max_age` and `request_full_test` are still accepted in `landing.toml` and ignored. The nightly full test finds reds and files a ticket per failing group; it does not decide what may be skipped.
