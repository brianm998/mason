# 3467: a red full test holds no task (removes the hold of 2354)

Decision (owner, 2026-12-22): remove the admission hold on a red or twice cut-off full test
(#2425, decision 2354), its `mason nightly-lift` command and its lift. No other project-wide hold
on the full test replaces it.

Why: no real full test had been green since at least 2026-11-22, so the hold never ended by
itself (the owner lifted it 11 times from 2026-12-13 to 2026-12-22). Landing was never gated by
it, so it kept no bad code out, and it delayed fixes.

Where a red develop is stopped from reaching the owner: a MASON that follows a `green:<branch>`
update channel (`update.rs`) takes over only to a commit with a green post-land run or full test,
and the release checks are unchanged. A `branch:<name>` channel has no such rule: it takes the
branch head after the new build's self-test. The channel is set in `update.toml`, outside this
repository; the owner's installation read `branch:develop` on 2026-12-22, so there a red develop
is not stopped by this until the channel is changed. The owner chose on 2026-12-22 to keep that
channel, so that fixes keep reaching them. A red full test is shown on the project's
status with its open fix tasks, and those tasks stay urgent. The red lane, the post-land
admission hold and the check hold are unchanged.

The lift route answers 410. The `nightly_lifts` table and its migration stay (append-only);
nothing reads or writes it. Owner approval: the owner chose this removal on 2026-12-22
(`selfguard.rs` and `landing.rs` are protected).
