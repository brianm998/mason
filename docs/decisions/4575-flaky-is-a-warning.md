# 4575: flaky tests are a warning beside the base, not a red base

Decision: the landing views split the base branch's known set into three groups.

- **Red:** a test with an unexpired `base` ledger row, also when it is quarantined as well.
- **Flaky:** a test held only by a quarantine that is not on probation, automatic or a person's.
- **Confirming:** a test held only by automatic quarantines on probation (#4728).

`develop_red` holds only the first. `develop_flaky` (`ProjectLanding`, `ProjectCard`,
`GET /landing`) lists the second, and its line never says the base is green: only the base verdict
and CI say that. `CiStatus.state` does not change. Before this, four automatic quarantines, which
stop nothing, read as "develop red" beside a green base verdict (which does not count them,
decision 4049).

## Cause of a flake

One of `race`, `test`, `outside`, `unknown`. The fix task is asked to end a commit message with
`Flake-Cause: race|test|outside`. It is read from the task's own commits when its submission is
accepted and kept in the quarantine row, so it goes when the quarantine is lifted. A missing or
other value is `unknown`. It never refuses a submission.

## A flaky test that now always fails is red

A test of an automatic quarantine that is not on probation, and that fails the run and its rerun,
is run alone at the base, at most once per base commit. Failing there at two different base commits
with no pass between them, it gets a `base` row under `<suite>~ledger` beside the quarantine, and
its fix task becomes urgent with a note (one is filed if none is open). A pass at the base, or in
any green run, starts the count again. A person's quarantine is left alone.

This only makes MASON stricter in what it shows and raises. The new row is an ordinary base red:
it counts toward `known_red_max`, it is lifted when the test passes, and, like the row `regressed`
writes, it excuses the same failure for as long as it lasts, which can be longer than the
quarantine it stands beside.

## Raising what is left lying

- A flaky fix task is filed at high priority when an earlier fix landed and did not hold.
- One still queued at normal priority after 48 hours in that state is raised to high.
- An automatic quarantine that is not on probation and has no fix task gets one, at high.

MASON never lowers a priority and never changes one a person set (through the priority route or
the tracker's label), which also holds for the urgent raise above; the note is still added.

A person's quarantine gets no fix task of MASON's: it never goes on probation, so canceling such a
task would only have it filed again at the next sweep. It shows as "has no fix task".

## Not chosen

- Telling "always fails" from the run's own reruns: a change under test can break the test, so
  only the base answers.
- One failing base run: a flaky test fails one run often enough.
