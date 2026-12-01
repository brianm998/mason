# 1469: the Linux exit-script reds are fixed in the tests

Status: accepted.

## Context
`CI/exit-scripts (ubuntu-latest, 2)` was red on `develop`. s193 (Windows type-check, tests included) hit `std::os::unix` in an ungated test in `xcodecache.rs`. s162 failed because `mason doctor` exited non-zero: its fixture set no `claude_bin`, the runner has no `claude` on PATH, and the daemon reported that the project's agent could not run.

## Decision
Gate the symlink test on unix, and give s162's fixture its own stub agent binary, as the self-test does with `fake-claude`. `mason doctor` is not changed: a project whose agent cannot run should still fail it.

## Consequences
- An exit test that runs `mason doctor` on a project with an agent step must set `claude_bin`.
