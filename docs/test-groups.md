# Test groups

A project may sort its tests into groups by how long they take, and say which groups run in which
step. A project with no groups runs its tests as before: every rule below is off.

## Settings (owner's, in the project's registration file)

```toml
[test_groups.fast]
up_to_s = 1                                  # mean time below this; borders may be fractions
steps = ["develop", "testing", "landing", "nightly"]

[test_groups.medium]
up_to_s = 20
steps = ["testing", "landing", "nightly"]

[test_groups.slow]                           # no up_to_s: everything longer
steps = ["nightly"]
on_red = "warn"                              # default "red"
```

- Groups are ordered by `up_to_s`. Exactly one group has no `up_to_s`, and no two are equal.
- A mean equal to a border belongs to the longer group.
- A group's name is lowercase letters, digits, `-` and `_`, and a border is above 0.
- The steps are `develop`, `testing`, `landing` and `nightly`.
- `landing` is filtered only when at least one group names it. With none, as in settings written
  before the step existed, landing runs everything it picked.
- Every group names at least one step. `nightly` must cover every group, so every test runs at least once a night.
- `on_red = "warn"` weakens a guard: only the owner sets it, with a confirmation.

## Which group a test is in

- The mean of the kept times of the test (`test_times`), without `wait:` hosts and `~ledger` rows,
  over the 14 days before its newest one: an old host's times do not hold it for ever.
- A test that has a group changes it only when its mean is more than 10% past the border, so a test
  near a border does not flap. When the owner moves a border, all tests are sorted afresh.
- A test with no time yet is `unmeasured`. It runs in `testing` and `nightly`, is never a warning,
  and gets its group from its first recorded time.
- A suite that records no time per test (exit scripts, fmt, clippy, guards) is not grouped and runs
  as before. So does a suite with no recorded time yet, in every step.
- Times are kept by bare test name, so tests of one name in two crates of a suite share a time and a
  group.

## Changing and reading them

`mason project test-groups <P>` prints each group with its tests and estimated time; `set`, `remove`
and `--preset time` change them (`GET|POST /projects/{name}/settings`, keys
`test_groups.<name>.up_to_s|steps|on_red`; several keys in one `set` are checked and written as one).
Setting or unsetting `on_red` needs a confirmation (`--yes`), and so does any change that puts
more run time under `warn` groups: moving a border, or adding or removing a group beside one.
Narrowing the `warn` range, and changing steps, do not.

The estimated time of a group is, per suite, the sum of its tests' means over the suite's `shards`
(1 without them), never less than its longest test. A test not recorded in the last 14 days is not
counted. The unmeasured count is the tests that ran in those 14 days and recorded no time.

## What runs

The groups filter what the selection already picked; they never add a test to a narrowed pick.

| Step    | Runs |
| ------- | ---- |
| develop | Picked tests in a `develop` group. A test the agent names itself always runs. |
| testing | Picked tests in a `testing` group and unmeasured ones. One that already passed on the same tree is credited, not run again; one that did not is run. |
| nightly | Every test in a `nightly` group, through MASON, so that its time is recorded. |
| landing | Picked tests in a `landing` group and unmeasured ones, when a group names `landing`; else everything picked. Less, in every project, what a member already passed (below). |

### At landing

The batch's pick, a batch suite run whole
(it could not be narrowed, a changed definition, testing level `full`), the re-check after a split,
the rerun of a cut-off run or of failing test binaries, the post-land runs and the check of an
untested landing are filtered. Always run, whatever their group:

- tests the batch adds or edits;
- tests a member of the batch was filed to fix;
- tests already seen red in this batch, and the tests a post-land hold waits for;
- the smoke and regression sets.

A red of one of them is judged as before (`on_red` does not change). Not filtered: runs that name
tests exactly (the `regression` suite, a skipped task's own tests, reruns and blame of named reds),
a forced whole run (`whole_every`), a member with `--testing-override full`, the smoke set of
testing level `smoke`, the post-land tier while landing is frozen, the run of a push landing did
not make, and the nightly. A hold on a red that names no test leaves the post-land run unfiltered.
A suite with nothing left is reported as not run, and the batch lands. The batch note says what
was left out. Such a run is never taken for a whole one: it pays no suite debt.

### What a member already passed

This applies to every project, with test groups or without (#3133, decision 2965). Landing does
not run a test again that a batch member's testing step passed on the member's current tree: the
step's own runs, what it credited from an earlier tree, and the `run_check` passes it credited.

A testing step's run **on this Mac** uses the task's worktree, so its passes are kept only when the
tracked and untracked (not ignored) files were exactly `HEAD`'s tree both when the run started and
when it ended, and `HEAD` did not move. They are kept apart, under their own kind, and only this
rule of landing reads them: the nightly's reuse, debts, the known-red ledger, CI and whole-run
evidence do not count them. As everywhere, a known red, a name that failed anywhere in the run, a
credited pass and a cut run leave no pass, and a red takes back an earlier pass of the name.
The names are left out of whole targets and packages as well as filtered lines, in the same pass
as the groups. It covers the batch's pick, a batch suite run whole because it could not be
narrowed or its definition changed, the re-check after a split and the rerun of a cut-off run.

When the batch's tree is the member's tree, every such pass counts. Otherwise landing asks the
selection it narrows with, as the re-check after a split does, what may answer differently between
the two trees: every file that differs (the other members' changes, what the base gained, resolved
conflicts, regenerated files, fix-forward commits), less those the impact map sends only to other
suites, each compared with its text in the member's tree. A passed test the pick holds, by name or
by a whole target or package, runs. So the rule is as strict as landing itself: a file the
selection places in no cargo test starts no test here either. A passed test also runs when:

- the selection runs the suite whole over that difference (a `Cargo.toml`, a file the suite's
  command names), or the member's tested tree is gone: none of that member's passes count, and the
  note says why;
- its name is held by no test of the tree, or by two.

One member's pass is enough.

Two parts of that difference are passed over, in this comparison only. The pick of a task's
checks, of its testing step, of landing itself and of the re-check after a split treats them as it
always did, and so does the strict rule on stale coverage.

- **A new Rust file**, with the added `mod` line that declares it (visibility and plain attributes
  such as `cfg`, `doc` or `path`). Every other change of the same files is judged as before. The
  file is not passed over when it holds `macro_rules!`, an attribute that is not on a short list of
  harmless ones (`macro_use`, `macro_export`, `no_mangle`, `export_name`, `link_section`,
  registrations such as `ctor`, `global_allocator`, `panic_handler`, any other derive), a call of
  an unknown macro, an `impl` for a type the file does not declare (also one inside a body),
  `extern`, or a crate-level `#![..]` other than a lint or `cfg`; when it is a build script, a
  crate root or part of a proc-macro crate, takes the place of a module (`x.rs` for `x/mod.rs`),
  is named like a dependency, or does not parse. Its own tests are new, so they run.
- **A `Cargo.lock`** whose only difference is the version of the packages that have no `source`
  (the workspace's own), and that version inside their `dependencies` lines.

Both change what the source tree holds, so a test whose own file reads it
(`CARGO_MANIFEST_DIR`, a module list, `git ls-files`) still runs. A test that reads the tree only
through a helper in another file is not seen.

A test that a smoke or regression set line names is never left out: some of them read the whole
source tree (the config census), which the selection cannot see.

A batch runs the regression set once (decisions 4380 and 4737). Where the round runs
`cargo-workspace` on this Mac through `scripts/test-shard.py`, that run takes the set as its first
part: the lines of `.mason/regression-tests.txt` go to it as `first_lines`, their tests run before
all others with the lines' own packages and targets, a red there stops nothing, and no test runs
there twice. The `regression` suite is recorded as passed on the tree once every name of the set
has passed, whatever becomes of the rest of the run. Land now waits for that part and may end the
run after it. A red that the cargo run names is judged and rerun there. A name that did not run, or
a red the cargo run does not name, and the `regression` suite runs by itself after it.

Elsewhere (the quick route, a batch without that cargo run, skipped testing, a run on GitHub or a
node) the `regression` suite runs first, by itself, and what it passed is left out of the
`cargo-workspace` run of the same round on the same tree; the note says "N regression test(s) not
run again: the regression suite passed them on this tree". A red or cut run of that suite leaves
nothing out, nor does a forced whole run, a search for the culprit, a member with
`--testing-override full`, or a tree that changed between the two runs.

It also runs when it is on the known-red ledger, when a member was filed to fix it, or when it
was red for a member in its last round or in this batch. "Tests the batch adds or edits always
run" holds against the groups only. Nothing is left out of a forced whole run (`whole_every`), a
batch at testing level `full` or `smoke`, a search for the culprit of a red (its probes and
reruns), the post-land runs or the nightly.

The note says "N test(s) left out because a member already passed them", or in a few words why
nothing could be. A suite that goes through `scripts/test-shard.py` leaves out the whole list
(see below). For any other, when the list is too long for a command line, the slowest are left out
first and the note says how many still run. A left-out test is not proved again: the run is a
narrowed one, so it records no whole green, pays no debt and lifts no known red.

A red to be proved again runs whatever its group, and so does a smoke or regression set line.
`develop` also runs a test the change adds or edits, and under `testing` a level widened to
`full` is filtered too; only an owner's `--testing-override` to `full` runs everything. A suite a
landing split blamed for the task runs whole.

Names are left out with libtest's `--skip`, which matches substrings: a name that would also skip
a test that runs is left in. A shard runner gets the names as `leave` in `.mason/run.json`.

A landing command that goes through `scripts/test-shard.py` carries no names (decision 4647). A run
on this Mac reads them from a file in the batch's log directory, named by `MASON_RUN_JSON`: `skip`
for what a member, an earlier round or the regression suite passed, `leave` for what the groups
leave out. A file that cannot be written or read leaves nothing out.

A list too long for a command line is shortened until it fits, in `run_check`, the test step and,
for a suite that does not go through `scripts/test-shard.py`, at landing: the names with the longest recorded time stay left out, three quarters of the list is
kept at each try, and a test with no recorded time is taken off first. A name taken off the list
runs. The note says how many were left out and how many more did not fit the command. Only a list
that cannot be shortened to fit leaves nothing out. Filtering needs a
`dev_command` with `{tests_for_change}`: other suites (swift and other `narrow` units, exit
scripts, a whole command of its own) run as before, doc tests are not filtered, and
`mason check` shows and runs the unfiltered pick.

`cargo-unit` and `cargo-build` checks read the groups of their own suite and then those of
`cargo-workspace`. A gate check that left tests out records no green for the test step to reuse.

The nightly is a `kind = "suites"` schedule that lists the timed suites. In a project with groups
it runs a suite even when a CI job already proved it green at that commit, so that the tests are
timed. It waits for its slots at a landing's rank, since nothing else runs the slow tests, and a
nightly that a restart of masond cut off starts again with the new daemon.

A test left out by its group is **not run**, never passed: it is no credit, pays no debt, lifts no
known red, and a filtered run is never recorded as a whole one. A pick with nothing left in the
step's groups is said as such; it does not fall back to the whole suite.

#### What an earlier round of the batch passed

A batch that starts a new round (a member left, the batch ahead did not hold, a red after
folding, a restart that assembled the tree again) does not run again what an earlier round of the
same batch passed (#4465, decision 4494). Each round keeps the tree its suites ran over, the
tests that passed on it and the tests that were red. A later round treats that record like a
member's passes: the selection is asked what differs between the round's tree and the new one,
under the same `member_passes` rule, and everything above that runs a passed test still does.
In addition:

- a test red in any round of the batch runs in every later one;
- a test the batch adds or edits runs, whatever an earlier round said of it;
- a suite that was cut, or red without naming its failures, vouches for nothing, and nor does a
  round during which the tree moved;
- a difference that touches `.mason/` takes nothing from that round.

The note says "N test(s) left out because round R of this batch passed them". The record is a
file in the landing directory, removed when the batch ends.

#### `member_passes = "overlap"`

`member_passes` in `landing.toml` says which changed files that question is asked about.
`"selection"`, the default, is the rule above: every file that differs. `"overlap"` (#4446) asks
it of fewer files. What the base gained was tested when it landed and each member's change on its
own tree, so only their meeting is untested. For each member the files of the difference are cut
to:

- those the member changed itself: its diff from its merge base with the batch's base, by path,
  both names of a moved file, and every path one of its own commits touched;
- those the batch wrote for itself: what a conflict resolver or a fix-forward commit changed (a
  merge is compared with what git alone would have made of its parents).

A file only the base or only another member changed starts no test for this member's passes. A
test the batch adds or edits still runs when its file differs from the member's tested tree.
Everything else is as above: the reds, the known-red ledger, the smoke and regression sets, names
held by two tests or none, and a `Cargo.toml`, build script or command file among the files that
are left runs the suite whole. Level `full` or `smoke`, a forced whole run, a search for the
culprit, post-land runs and the nightly leave nothing out under either rule.

The batch note says `N test(s) left out because a member already passed them (overlap rule: K
file(s) both sides changed)`, where K counts the files the picks were made over. Such a run is a
narrowed run: no whole green, no debt paid. After the batch lands, the post-land run runs the
batch tier on the new tip, as for a task that landed alone, so a red from two changes that share
no file is found there and rerun, reverted or fixed by the usual rules.

## A red in a `warn` group

If every test that still fails is in a `warn` group, the run ends as passed with a warning. The
names are recorded and shown yellow. It sends no task back, holds and splits no landing, starts no
red pause and files no urgent task. One failing test of another group, an unmeasured test, a build
error, a crash or a cut run makes it red as before.

A warned test proves nothing: it is no green evidence, pays no debt, and never enters the known-red
ledger. A post-land hold whose remaining reds are all in `warn` groups lifts.

A CI job is judged from its log, and is a warning only when the log accounts for every failure: the
names match the summaries' counts, and, without `test-shard.py`, cargo's closing
`error: N targets failed` shows that `--no-fail-fast` ran every target. A red that names no test
(lint, build, floor, a job list with no log) stays red.

## Tests that run alone

A test of a cargo suite that is seen flaky in three tasks within seven days is put on the project's
runs-alone list instead of into quarantine (decision 4786). Runs leave it out of the parallel pass
and run it afterwards with `--test-threads=1`; it still fails the run when it fails. The nightly
run keeps it in the parallel pass, and 20 passes there take it off the list.
`mason project test-groups <P>` shows the list under the groups, with each test's flaky sightings
of the last seven days and its nightly passes, whether or not the project has test groups.
