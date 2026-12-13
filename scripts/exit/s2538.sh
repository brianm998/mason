#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2538 exit test: read-only sessions load user settings only; env stays out of argv (decision 2313).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2538.md
cargo test -q -p mason-adapters read_only_sessions_load_user_settings_only
cargo test -q -p mason-step-host env_arg_tests
cargo test -q -p mason-step-host --test host no_env_value_is_a_host_argument
cargo test -q -p mason-daemon --test it session_sources
echo "OK s2538"
