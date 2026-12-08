<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1854: exit-beside flake: diagnose first

The flake did not reproduce in 12 loop runs, so no fix is guessed in PROTECTED `suites.rs`.
The test now reports the task's step runs and logs on failure. The quarantine stays until a
failure with that output names the cause.
