# Landing steps

One ordered list of steps that queue items, batches, the daemon's protocol (`BatchLine`,
`BatchDetail`, `TaskLanding`) and `mason landing` all use. The enum is
`mason_core::landing_step::StepId`; a unit test reads the table below, so the two cannot drift.
Each batch's entries are recorded in the store's `batch_steps` table (batch, step, round,
entered_at, left_at, outcome). The older `batch_phases` rows and the phase strings
(`forming`, `merged`, `verifying`, `red`, `promoting`, then an end) are unchanged: older
monitors read them.

Being held for capacity (an integration slot, a node, a runner unit, the network) is not a step.
It is a waiting reason on the current step, so "suites, waiting for a node" reads as one thing.

| # | id | name | what it covers |
|---|----|------|----------------|
| 1 | `queued` | queued | In the landing queue, not yet in a batch (window, place in line). A task state, not a batch step; it is here so queue items and batches share one vocabulary. Reported on `TaskLanding`. |
| 2 | `forming` | forming | The batch row is made; waiting for an integration slot, for the batch it stacks on (`stack_target`), or retrying a failed fetch. Entered at the top of `Runner::run` and where the fetch is retried. |
| 3 | `merging` | merging | Fetch, reset, then merging each member in turn, with the conflict resolver, the audit and the protect check (`assemble_on`), up to `record("merged")`, and the append-only check. Entered at the top of each round. |
| 4 | `lint` | lint | The lint tier (`lint_checks`). |
| 5 | `build` | build floor | The build floor (`build_floor`). |
| 6 | `suites` | suites | The local batch, clients and exit tiers (`run_local`). |
| 7 | `fast` | fast tier | The fast tier and the own tests of the landing minimum (`fast_tests`, `own_tests`). |
| 8 | `ci` | CI | CI on a candidate ref (`ci_verify`) or the pull request's checks (`pr_verify`). |
| 9 | `finding_cause` | finding the cause | The batch is red: the base-builds check, pinning a CI red, the red ladder (`cfg.ladder`) and the split search (`pin_red`) until `settle_pin`. A new verification round re-enters steps 3 to 8 with the round plus one. Entered where the red is recorded. |
| 10 | `fixing` | fixing (fix-forward) | The fix-forward attempt (`fix_round`), entered where `record("fixing")` is written and left when the attempt ends; the batch goes back to `finding_cause` or into a new round. |
| 11 | `waiting_ahead` | waiting for the batch ahead | Verified, waiting for the batch it stacks on to land (`wait_for_ahead`). |
| 12 | `promoting` | promoting | Merging the base in, re-checking after the base moved, pushing (`finish_with`). In PR mode it also covers review and the merge queue (`finish_pr`). Entered where `record("promoting")` is written. |
| 13 | `post_land` | post-land tier | The post-land tier after landing (`post_land`, solo `post_land_after`). The batch row is finished by then, but the batch holds the integration slot, so it counts as live. Its outcome is how the run ended: `green`, `red`, `unfinished` or `no_result`. |
| 14 | `ended` | ended | The outcome: `landed`, `parked`, `failed`, `yielded` or `abandoned`. Written when the runner is done, after the post-land tier. A batch the daemon abandoned at a restart gets it from `abandon_batch`. |

## Planned steps

A batch plans steps 2, 3 and 12 always. When `suites_for` has decided what will run, the batch
records which of steps 4 to 8 apply; the others are stored with outcome `skipped` and reported
as skipped, not pending. Before that is decided they are pending. `finding_cause`, `fixing`,
`waiting_ahead`, `post_land` and `ended` are listed once entered. A member's progress reads
"batch: step N of M, <name>", where M counts the listed steps that are not skipped.

The red ladder's reruns and the base re-check while promoting call the same check functions as a
round does; they do not move the batch off `finding_cause` or `promoting`.

## Landing alone, and `max_unproven`

With `verify = "after"` a task tested on the base as it stands lands alone: lint and a build
before the push, the tests after it. `max_unproven` in `.mason/landing.toml` (a whole number,
default 2; 0 means no limit) is how many such batches may have no green or red verdict on the
base (#4318) at once, running ones included. A verdict on a later tip settles the batches it
contains. At the limit a task takes the ordinary batch path, tested before it lands, and its
batch note says so. A fix for a red on the base and the owner's Land now are not held. The
landing page's project line shows the count and the limit.

"Tested on the base as it stands" also covers a base that has moved, when the move does not
reach the task:

- a changed `Cargo.toml`, `build.rs` or `rust-toolchain.toml` always does; a changed
  `Cargo.lock` only for a task that changed it or a `Cargo.toml`;
- a file both changed must merge cleanly, and the two must differ from the merge base in
  different functions of a Rust file, different lines of a `[resolve]` `sorted_rows`,
  `token_lines` or `generated` file, or different `[<group>.<name>]` tables of a TOML file named
  in `table_lists`. A line of a `sorted_rows` file is also known by its first column, and of a
  `token_lines` file by the text before ` -- `, so two sides cannot each add one entry;
- any other file both changed does not qualify, `.mason/mason.toml` and `.mason/landing.toml`
  included, and neither does a file one side added or removed.

## A backed-up queue (`[combine]`)

When the queue backs up, the normal plan lands it in many small batches: red fixes first and
alone, at most `max_size` tasks, overlapping and difficult tasks apart. With `[combine]`
enabled, MASON instead lands the waiting tasks that merge as one batch.

```toml
[combine]
enabled = true     # default false
min_tasks = 8      # at least this many eligible tasks wait (2 to 1000)
min_wait = "2h"    # the oldest of them has been ready this long
min_batches = 4    # the normal plan would need this many batches
max_tasks = 20     # the most tasks in the combined batch
max_removals = 3   # rounds that take a member out before the batch is given up (0 to 20)
cooldown = "6h"    # no other combined batch this long after one is dissolved
```

**Backed up** means all of: `min_tasks` eligible tasks, the oldest ready `min_wait`, a normal
plan of `min_batches`, and no dissolve within `cooldown`. A task is eligible when it is queued,
has no owner hold, is not held by a freeze, its own test step ran (no open skip or `tests:list`
debt) and it is not marked Land now or force. Red fixes are eligible.

**Members.** The eligible tasks, in queue order (rank, then ready time), are merged one after
another on the base's tip, each on top of the ones before. A task that conflicts is left out,
stays queued and is told why; `append_only` and the known resolvers (`[resolve]`, `json_union`)
apply as in assembly, and no resolver command or agent is asked. `max_size`, `difficult_max`,
hotspots and predicted overlaps do not keep a task out. With fewer than `min_tasks` merging,
nothing changes.

**The batch.** Running batches are never cut: no new normal batch forms, and the combined one
forms when they have ended (Land now and force still start). Nothing runs beside it or stacks
on it. It is an ordinary tested batch in every check: assembly, lint, build, every tier,
regression, approvals and protected files, promotion, debts and post-land runs.

**A red one** takes a member out only on evidence against it: its own test, the author of the
failing tests, the failing tests passing on the tree without it, or a lint or build error that
is its change or in a file only it touches. That member goes back to development and the rest
are verified again, running what failed and what the removal can reach where that is known. There is
no fix-forward, bisect, divide or model judge. When nothing pins the red, or it is red again
after `max_removals` rounds, the batch is **dissolved**: every remaining member returns to its
place in the queue, none is sent back or charged a failure, one alert is raised and the
cooldown starts. `mason landing` shows the running combined batch, who was left out and why,
and a cooldown.

**A failure that is nobody's red** (a refused push, a CI service or node that gave no result, a
script not run for lack of time, no network) does not dissolve the batch: no cooldown, no
dissolve alert, nobody sent back. It is handled as for any batch. A network or environment
failure puts the members back in the queue and holds landing until the pause has passed. Any
other service failure fails the members' landing step as outside the code, which is retried
automatically (`auto_retry_delays`, at most once per delay inside the window, and not again
with the same head, base and failure), so it cannot form and fail in a loop.

## Reverting a break (`post_land_revert`)

With `[on_red] post_land_revert = true`, a red on the base is taken off first and fixed
afterwards. It applies to a red post-land run and to a red direct push.

- **Which landing.** The one the open incident first saw red (its first bad commit), else the one
  the post-land bisect pinned. The names must be red on its commit again, run alone where the
  project has a `rerun_filter`.
- **Its parent.** The base it was pushed onto must be green in those names. A red parent means an
  earlier landing is the cause and is looked at instead, at most three back.
- **A batch of several tasks.** Its member merges are run in order; the first red one is reverted
  and the others stay landed. When they cannot be told apart (a run gives no result, none is red,
  or later members build on the culprit) the whole batch is reverted.
- **A direct push** has 30 minutes from the confirmed red. If no fix task of it has landed or is
  landing by then and the names are still red on the tip, its commits are reverted the same way,
  one alert names them and the revert, and its fix tasks are told. A restart keeps the wait.
- **Never by itself:** a change to `crates/store/src/migrations.rs` or
  `crates/store/migrations.lock`, a revert, a fix (a fix task, or a direct commit whose subject
  starts with `Fix`), or a revert that does not apply to the tip. These keep the fix task.
- The revert passes lint (run again once when red: a killed run is no verdict) and the build
  before it is pushed. Each one is a row of `revert_log`, and the reverted commits stay in history.
- Each reverted task goes back to development with the failing output and the revert commit, on a
  branch that starts at the revert with its change applied again. A plain merge of the base would
  leave the change out.
- Each refusal is noted on the batch (`not reverted: ...`) and on the incident.

## Restart

When a batch is reopened after a restart, the entry the old daemon left open is ended with outcome
`interrupted` and the step is entered again.

## Not here yet

Progress inside a step, usual times per step and step-aware stuck detection are later tasks;
the monitors come after them. Nothing here changes a verdict, a gate, an order or a slot decision.
