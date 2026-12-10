# 2086: fold plain -p groups into one run; a pick of every package runs whole

## Context

A narrowed pick is a list of `cargo test` argument groups. `scope::expand` ran each group as its
own command, chained with `&&` for a build and `|| mason_narrow_rc=1;` for a run. Landing batch
#1384 touched every crate's `Cargo.toml`, so its pick was 21 plain groups (`-p mason-adapter-api`,
`-p mason-adapters`, ...). It ran as 21 builds and 21 runs, each one re-resolving and relinking,
for a pick that was the whole workspace.

## Decision

- `scope::expand` folds every plain whole-package group (only `-p X` / `--package X` words, no
  target, kind flag or filter) into one group `-p a -p b -p c`, placed where the first of them
  stood. Groups with `--test`, `--lib`, `--doc` or a filter stay their own commands, as before.
  This applies to every narrowed command `expand` builds (task checks, the test step, landing
  batches, the shard command, a rerun plan), run and build alike.
- `narrow_for_batch_plus` returns `Err("the pick covers every package")` when the plain groups
  (or a `{packages}` list) name every workspace member. The landing batch then runs the suite's
  own `command` whole and notes "the batch runs it whole because the pick covers every package".
- When two or more plain groups were folded, the batch note adds "narrowed to N packages in one
  run".

## Why this is safe

Folding runs exactly the same packages' tests, once each. Running whole instead of a pick that
covers every member never runs fewer tests: the whole suite runs every target of every member.
