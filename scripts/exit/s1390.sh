#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1390 exit test: a `command` schedule kind parses, runs from a clean base checkout, honours if_changed and force, and alerts once.
set -euo pipefail
cd "$(dirname "$0")/../.."
test -f docs/decisions/1380-command-schedule-kind.md
test -f docs/examples/command-schedule.project.toml
cargo test -p mason-daemon --lib a_command_schedule_reads_its_keys
cargo test -p mason-daemon --test it command_schedule::
echo "s1390 ok"
