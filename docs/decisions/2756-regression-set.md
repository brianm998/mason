# 2756: A regression set that runs in a testing pause and with C0 changes

A repeat of a break that already reached develop landed unverified: a task's test step runs what
the coverage map says its change affects plus the smoke set, and a batch of tasks that are all
immune to testing (a testing pause, #2811) runs lint and the build floor only.

**Amends #2811.** Its "lint and the build floor only" becomes: lint, the build floor, and then the
`regression` suite. `.mason/regression-tests.txt` (the smoke file's format, edited by the owner)
lists tests that went red on develop and were fixed.

- A task's test step and a landing batch add the file's lines to the narrowing (`narrow_for`, like
  the smoke set) when any changed path is C0 in `.mason/tiers.toml` (#2897); a path the manifest
  does not name is C2, and no manifest means no path is C0.
- A batch of which every task is immune adds the suite `regression` to its suites. The suite has
  `keep_on_skip`, so a `tests:all` debt does not skip it; it is in no step's `suites` and no impact
  line, so no other batch runs it. Its red parks or blames the batch as any suite's does; its green
  is evidence of `regression` only, so no `tests:all` debt is settled by it.
- Fix tasks filed for a develop red (`basecheck`, `redwatch`, `exhausted`) end with the sentence
  "Add the test that failed to `.mason/regression-tests.txt` (under 10 s)".
- The file is in `ignorable` and in `[impact]` like the smoke file.

The seed is the 72 cargo tests of the audit (2026-12-14, item N2), grouped one line per target.
