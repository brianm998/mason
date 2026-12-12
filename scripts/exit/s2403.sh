#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2403 exit test: planted hooks, core.fsmonitor and core.sshCommand in .git never run for the daemon's git; the registered ssh_command does; a repository with filter.* is refused (decision 2178).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2403.md
cargo test -p mason-daemon --test it git_hygiene
cargo test -p mason-landing --test ssh_config
cargo test -p mason-daemon --test git_spawn
echo "OK s2403"
