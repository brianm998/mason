# 2009: `mason check` uses the test step's selection, run as interactive checks

Status: accepted (task 2203).

## Context

star kept a second rule table for `starpipe check` that drifted from what MASON's test step
selects. A person or a session that is not a task had no way to ask MASON which suites a change
needs, or to run just those where the pipeline would run them.

## Decision

- The suite selection is `suites::plan_for(.., When::TestStep)`, called unchanged. `mason check`
  adds only the reason text: which changed path and which impact-map glob, an unmapped path, an
  unreadable diff, a suite named with `--suite`, or a level not bound to the test step. It adds no
  heuristic of its own and looks at no words in file names.
- `--suite S` keeps only the named suites, and a named suite runs even if the map would not
  select it. That is an explicit request, and the reason says the test step would not run it.
- A run is a `hostedcheck` run with the suite as its place and no task, so placement decides
  node, GitHub or this Mac as for any check, and `coordinator_only` holds. What it holds is asked
  of the broker at an interactive rank, ahead of pipeline work, as `mason run` is for a person.
- A suite that narrows by the change (`narrow_packages` with a `dev_command`) is narrowed by
  `scope::narrow_with`, the coverage selection, with the test step's inputs. That call site is a
  copy and not a shared function, because the test step's own call is in the protected
  `suites.rs`. Folding both into one function is follow-up work that needs the owner's approval.
- Long runs do not fit one 120 s API call. So the daemon runs them in the background, and the CLI
  polls `/check/poll` every 2 s. The run is kept in memory and is lost on a restart.
- The verdict is `judge` on the suite's parser output. Classification (known red, quarantine,
  flaky, baseline) is not done. A person reading `mason check` sees the plain verdict.

## Not verified

No run through a node or GitHub was made. See stage note s2234.
