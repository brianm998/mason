<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3601: an update is urgent for a fix only when the fix changes what the daemon runs

Status: waits for the owner's approval (it changes when the daemon restarts itself). Task #3880.

## Rule

A landed fix task or urgent task makes an update urgent only when its own merge changes a file the update path rules weigh `Normal`; the owner's mark and an unreadable landing configuration stay urgent regardless.

## Why

Almost every range held a fix of a red base, mostly test-only, so every update was urgent and reopened landing batches.

## Trade-off

A fix of a base red or a freeze that changes only what the daemon reads from the base (`.mason/`, weighed low) or only tests no longer restarts the daemon early: neither is part of the build. A task with no merge to judge by stays urgent.
