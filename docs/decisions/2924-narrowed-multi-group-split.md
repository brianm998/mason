# 2924: a narrowed pick of several groups is split across runners in one call of the shard script

Summary: a narrowed test pick with several groups is split across the suite's runners as one call of `scripts/test-shard.py` that lists every group's executables once and shares the union.

Status: accepted (owner approved the protected files on 2026-12-17).

## Problem

A task's test step runs the narrowed `cargo-workspace` pick. With several groups, `scope::expand`
built a chain of separate calls, one `( test-shard.py -- cargo test ... ) || ...` per group, and
`suites::dev_shard_for` gave up on any pick with a name-filtered group, so a pick such as run
17928's (seventeen groups, one of them `-p mason-daemon` whole, about 4,250 tests) ran on one
GitHub runner with `shards = 1` and was cut off at 58 minutes. A whole-workspace run is split 8 ways
and finishes its tests in about 30 minutes.

## Decision

- `scripts/test-shard.py` takes several cargo commands in one call, with a `+++` word between them.
  It lists every command's test executables once each, takes each command's own picks (its name
  filters included) and unites them, and shares the union by the run's shard lists as it shares
  a whole run: a test two commands pick runs once. `--emit-manifest` writes one manifest for all
  of them (the compound form wrote one per call into the same directory, and the last one won).
- `scope::expand` writes that form for a shard template that is one plain call of the script and a
  pick of several groups. A template with something chained after the script keeps the old
  chain of calls.
- Name filters are passed through per group, not kept apart: each group carries its own, so a
  filtered group and a whole one in the same pick split together. The alternative, a filtered group
  on its own in the split, needs a second call of the script, and so a second build and listing
  and two sets of shards to hold units for.
- `suites::dev_shard_for` splits a pick that has at least one group that is not filtered, a whole
  package or test target, because that is the one that can cost an hour. A pick of filtered groups
  only, or a single filtered group, still stays on one runner unless its recorded time is long
  (#1278): it is a handful of tests by name, and eight jobs would cost more than they save.
- `remote::shard_command` is unchanged: the filled-in `dev_shard_command` is a shard command, so a
  narrowed run gets the suite's shards. The grant sizes it as before (`split_for_grant`), and the
  landing cap of four shards (decision 2423) applies to it.
- The node path (`hostedcheck::execute_on_node`) runs the same command, in the same shards, so it
  needs no change.

## Not verified

No real GitHub run was made from here: the split, the build job's manifest for several groups and
the runners' shares were run against a fake cargo and in daemon tests only.
