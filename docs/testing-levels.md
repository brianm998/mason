# Testing levels

A filed task says how much testing it needs with one word. The word is stored on the task
(task overrides `testing.level` and `testing.override`) and shown in `mason task show`,
`/tasks/{id}` and the task page of the monitors ("Testing: smoke (filed)", "full (override)").

| Level    | What runs |
| -------- | --------- |
| `none`   | Lint and the build only. No test targets. The test step still runs the suites that need nothing. |
| `smoke`  | Lint, build and the smoke set (`.mason/smoke-tests.txt`). The test step still runs the suites that need nothing. |
| `medium` | The default. The tests the coverage selector picks for the changed files, plus the smoke set (and the regression set when C0 code is touched). |
| `full`   | Full regression in the landing batch and the runs after it: the whole cargo workspace, the regression set (`.mason/regression-tests.txt`), all exit scripts, and the client suites when clients are touched. The test step of a filed `full` picks as `medium` does and always adds the regression set. |

Anything else is refused with this list. A task filed with no level is `medium`.

## Widen only, and `override`

Without `override`, the selector may widen the level from the changed files but never narrow it
below what was filed. With `override`, the filed level is used exactly. `override` is the owner's
alone: `mason task add --testing L --testing-override`, `mason task testing <id> L --override`, or
an owner request to the daemon. From a tracker or an agent it is refused, and the level itself is
accepted.

## Saying it

- `mason task add "Title" --testing smoke [--testing-override]`. Without `--testing` it prints
  `testing: medium (default); say --testing none|smoke|medium|full`.
- `POST /tasks` fields `testing` and `testing_override`.
- Front matter at the top of a body: `testing: smoke`. (`testing_override:` in front matter is
  honoured only in the owner's own filing.)
- `mason task testing <id> <level> [--override]` (owner) changes it before the test step starts.

## Examples

- "Fix a typo in one label" is `smoke`.
- "Rename a private helper in one crate" is `medium`.
- "Change landing's merge rule" or "rewrite the scheduler" is `full`: its test step runs the
  selected tests and the regression set, and everything runs when it lands.
- A change to a README only is `none`.

An interactive agent asks the user before filing when the level is unclear. An automated filer
that cannot ask uses `medium`.

Vocabulary, storage and filing came first (#3302); the test step and landing obey the level below.

## What the test step and landing do with it

The test step and the landing batch obey the level (#3303). The effective level is the filed one,
widened by the selector (C0 code: at least `medium`; a path no coverage pick can place or that
reaches every target, such as `Cargo.toml`, `.mason/**`, a migration or `build.rs`: `full`), never
narrowed unless `override`. It is said on the step ("testing level: filed smoke, widened to
medium: C0 code in x.rs") and in `mason task show`. A batch runs the widest level of its members.
A task filed `full` with no widening narrows in the test step: the `medium` pick (changed files and
coverage, plus the smoke set) and always the regression set, with the exit scripts and client suites
selected as at `medium`. Its level line says "testing level: full: selected tests now, everything at
landing". The test step still runs whole for a level the selector widened to `full` (no coverage pick
can place the change), and for a change of that kind filed as `full`, and for `full` with `override`,
which means exactly that level. Landing is the same in every case.
At `none` and `smoke` the test step still runs every suite that needs nothing: no build of its own
and no `uses`, its own or its environment's (the shell guards, the format check). They take seconds
and no slot, and the landing `lint` tier would fail on the same findings. The step's level line
names them.
A task below `medium` records a `tests:level` debt for the full test. An `override` below what the
selector wanted is noted in the debt and listed in `mason digest` as `forced_narrowing`.

## The landing minimum

Every landing batch runs lint, the build floor, the regression set and, for a member whose tests
it does not otherwise run (skipped, immune, a testing pause, Land now), the tests and exit scripts
that member added or edited. A task at `none` keeps lint and build only. The own tests are fitted
to 10 minutes by measured times, quickest first; the rest are owed. A red sends back only that
task. The owner can pass the own tests and the regression set, never by default, with
`mason task land-now <id> --skip-own-tests-and-regression --reason R` (decision 3472).
