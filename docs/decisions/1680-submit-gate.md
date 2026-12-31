# 1680: the daemon checks a submitted change itself (the submit gate)

Decision: when a develop turn calls `submit_change` and everything else about it is acceptable,
the daemon runs the test step's fast legs on the tree as a check host (as `run_check` does, the
model slot released while it runs). Red: `submit_change` is not accepted, and the agent gets the
check's note and "fix this and call submit_change again". Green, or a check with nothing to run
or cut off by the environment: the submit goes through. After `submit_gate_reds` gate reds in one
develop run (3 unless set) the next submit goes through and the test step decides.

- Switch and keys on the develop step: `submit_gate = true` (off when unset). It could not be switched on
  in `.mason/mason.toml` by this change: the running daemon rejects the unknown key until it has this
  build, so the owner adds `submit_gate = true` to `[step.develop]` after landing, `submit_gate_reds`, `submit_gate_suites` (default `fmt`, `clippy`; suites
  whose `check` key is `build` or `unit` are always included).
- The gate's greens go in the task's `greens.json` (#1283's per-suite tree keys) with a `from`
  starting `gate:`. Since decision 2864 there is a second store, per test, for greens of runs
  the daemon ran itself from a snapshot; `greens.json` is the one case that skips a whole suite
  without a listing.
- The test step (`suites.rs`) leaves out a suite whose gate green is on exactly its tree and says
  "green at the submit gate on this tree, not run again". A new commit, or the base fold, changes
  the tree and then everything runs.
- The develop prompt no longer asks for a final unscoped check before submitting.

## Why skipping gate-green suites in the test step does not weaken it (trust: verdict logic)

The gate runs the same suites with the same commands, narrowed the same way (an unscoped check,
from nothing: it first discards any green an agent's own check left for those suites), on the
same git tree the test step would test. Only a green the gate itself proved (`gate:` prefix) on a
tree equal to the test step's, with no failure recorded since, is reused whole; the gate does not
set `MASON_EXIT_CACHE`. An agent's `run_check` greens are no longer shut out as such (decision
2864): a test that a run the daemon itself ran from a snapshot passed is evidence, whoever started
that run, but only per test and under that decision's rules; a green from the agent's worktree is
still never reused. A red gate never
lets a change through before the limit. After the limit the test step runs everything itself.

## Not done

- The exit scripts the task itself adds or edits are not a gate leg yet: the `exit-scripts` suite
  selects by the coverage map and is not narrowed to the task's own scripts here. Name it in
  `submit_gate_suites` to include it.

## Amendment (#4869, stage s4865)

- `submit_gate_suites`, when set, is the whole list: the gate runs exactly those suites. Before,
  every `check = "build"` or `"unit"` suite was added to it, so the gate could not be limited to
  quick suites. When it is empty the default is unchanged (`fmt`, `clippy`, the `build`/`unit`
  checks).
- MASON's own `.mason/mason.toml` switches the gate on with `fmt`, `guards`, `exit-guards`,
  `exit-census` and `repo-scan`, none of which compiles. It had never been switched on. Test steps
  red only on `guards` were costing a whole round each.
- Consequence for decision 2055: MASON's gate does not build the Swift or Compose clients, because
  its list names no `build` check. `run_check build` still does, and so does a project whose list
  is empty.
- The develop prompt says the daemon checks a submitted change only when the gate is on for that
  run, and names the suites.
