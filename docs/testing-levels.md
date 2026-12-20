# Testing levels

A filed task says how much testing it needs with one word. The word is stored on the task
(task overrides `testing.level` and `testing.override`) and shown in `mason task show`,
`/tasks/{id}` and the task page of the monitors ("Testing: smoke (filed)", "full (override)").

| Level    | What runs |
| -------- | --------- |
| `none`   | Lint and the build only. No test targets. |
| `smoke`  | Lint, build and the smoke set (`.mason/smoke-tests.txt`). |
| `medium` | The default. The tests the coverage selector picks for the changed files, plus the smoke set (and the regression set when C0 code is touched). |
| `full`   | Full regression: the whole cargo workspace, the regression set (`.mason/regression-tests.txt`), all exit scripts, and the client suites when clients are touched, at the test step and in the landing batch. |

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
- "Change landing's merge rule" or "rewrite the scheduler" is `full`.
- A change to a README only is `none`.

An interactive agent asks the user before filing when the level is unclear. An automated filer
that cannot ask uses `medium`.

This change adds the vocabulary, storage, filing and docs. The test step and landing obey the
level in a follow-up task.
