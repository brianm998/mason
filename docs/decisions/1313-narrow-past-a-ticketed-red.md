# 1313: a batch narrows past a red full test whose every red job is ticketed

**Decision.** `narrow_gate` has a third answer. When the newest finished full test is red, its
red jobs are on record and each has an open ticket, it returns `NarrowPlus(jobs)`: the batch runs
its narrowed selection plus the red tests' cargo target groups, and its note names each job and
what stands behind it. It stays `Whole` when any red job has nothing behind it, when no red jobs
are on record, when the test is older than `full_test_max_age` with untested commits since, and
when no finished full test is on record. A cut-off run still says nothing. This amends 0797.

**Why.** Since s804 any red kept every batch on the whole suite until a green. From 2026-11-22 to
27 no full test of `mason` was green, so narrowing never applied although the reds were ticketed,
and tasks landed by skipping the suite instead, which proves less than a narrowed run.

**This is a gate change** and needs the owner's approval: a batch now proves less than the whole
suite while the base is known to be red.

**What counts as a ticket**, looked up when a batch asks (never stored):

- the open task the base-branch CI watch holds for the job;
- an open task (by title) or open tracker issue naming the job or its group;
- or, if the job's log named failures, **every** one of them being in an unexpired owner or flaky
  quarantine, in a known-red ledger entry whose fix task is open, or named by the title of an
  open task or issue.

A proposed task is an open ticket, as it is for filing dedupe. A landed or cancelled one is not,
so after its fix lands batches run whole until the next full test finishes.

**A `persistent_red` row alone does not count**, although the task text lists it. Such a row is
written for any test that failed on every run of one task's test step, including a test that
task's own change broke; it tracks no fix. When MASON decides such a test is the base's, it
writes a ledger entry and a fix task, and those count.

**Which tests are added.** Each red job's rerun hint (`-p x --test y`) filtered to the test names
in its log; the whole target when it named none; names with no hint over every workspace package.
A job that named no cargo test (Windows build, time limit, exit script) adds nothing: its ticket
is all that stands behind it. Exit scripts are not added to the exit tier. Log text reaches a
shell command only if it is made of `-p` and target flags, or of identifier characters and `:`.

**Age.** The 36 h rule applies to a red as it did to a green, measured from the red run.

**Not counted as red jobs.** Flaky, cancelled, infrastructure and unfinished jobs of a red run, as
in the verdict itself. A local `kind = "suites"` full test records no red jobs, so its red keeps
batches whole.

**Record.** `full_tests` has a new column `red` (JSON). Rows from before it read as unknown.

**Superseded (owner, 2026-12-08).** Narrowing no longer depends on the last full test: batches narrow by the changed files and measured coverage alone, whatever that test's verdict or age. `narrow_past_red`, `full_test_max_age` and `request_full_test` are still accepted in `landing.toml` and ignored. The nightly full test finds reds and files a ticket per failing group; it does not decide what may be skipped.
