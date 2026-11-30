# 1406: An Xcode compilation cache, passed as a settings file

Status: built, **off by default** (`xcode_cache`); measured only on a small fixture.

## What

One store per project, shared by every task, so a task's first Xcode build is not wholly cold. The
settings reach `xcodebuild` through `XCODE_XCCONFIG_FILE` in the command's environment.

## Why a settings file

The settings could be command-line arguments, which means rewriting commands in
`crates/daemon/src/suites.rs` (protected) or in each project's definition; or environment variables,
which Xcode ignores for a setting with a default (spike, `docs/stages/s1416.md`). The file needs
neither, and no protected file changes. Its cost: it is above the project's own settings, so a
project cannot turn the cache off for one target.

## Why paths are mapped

Xcode keys compiles on absolute paths. The worktree, the task's directories and Xcode's build
directories are mapped to fixed names, each directory under its given and its canonical name.

## Why the store is pruned whole entries at a time

The store is a set of databases (`builtin`, `generic`). Removing single files from one could leave it
unreadable, so a whole top-level entry goes. A miss is the worst that should follow. A directory
MASON did not make is never pruned. No new gate, budget or verdict rule: the existing disk floor is
only read.

## Why the line is added by the stall watcher

The line has to follow a suite's output, and suites are run by the protected `suites.rs`. The watcher
(`watch.rs`) holds each run's log and is dropped after the output has been read, so the line is in
the log and changes no verdict. With both stall rules off there is no watcher and no line.

## Limits

- Only a task's own commands: steps and `run_check`. Landing batches, base runs and debt runs have no
  task and get nothing.
- Only runs on this machine: a run sent to GitHub or a node is given `MASON_*` and the project's
  `test_env`, not these variables.
- A command that sets `XCODE_XCCONFIG_FILE` itself, or passes `-xcconfig`, can override the file.
- `swift build` does not read the file.

## Unverified

- `star`, or any project larger than the fixture; no build times were measured.
- Apple silicon, Xcode 27, a `.xcodeproj` (the fixture is a package), and `xcodebuild test`.
- Two builds using the store at once.
- Pruning while a build is using the store: expected to degrade to misses, not tried.
- Whether Xcode limits the store's size by itself (its log shows `ClangCachingPruneData` and
  `SwiftCachingPruneData` tasks; what they remove was not examined).
- The Tuist and Bitrise sources the task cites were not read; the setting names come from the
  installed Xcode's own build specifications and the spike.
- The daemon's own run of the whole path with a real Xcode: the real build uses the script's copy
  of the settings, and the daemon's tests run no Xcode.
