#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2723 exit test: an owner option with open_session + owner_steps has one help chat, and Done
# retries the task once with the steps and the chat's diffstat in the note.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2723.md
cargo test -q -p mason-daemon --test it -- owner_help_session
cargo test -q -p mason-daemon --test it -- owner_steps::
echo "OK s2723"
