#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1643 exit test: a lost node's alert names the cause; an owner-set reconnect command runs.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1643.md
cargo test -q -p mason-daemon --lib a_lost_alert_names_the_address_and_a_local_relay
cargo test -q -p mason-daemon --lib reconnect_runs_once_per_lost_spell
cargo test -q -p mason-daemon --lib the_reconnect_command_runs_and_its_exit_is_reported
echo "OK s1643"
