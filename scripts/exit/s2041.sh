#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2041 exit test (#1647): the Providers API. Through the daemon's router, with the fake agent and
# a stand-in `mason`: add an account, put it first, test it, and land a task on it with the same
# daemon running; ordering keeps comments; an invalid add gets the parser's message; a remove is
# refused while a session runs. The CLI's request bodies are checked by its unit tests.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2041.md
cargo test -q -p mason-daemon --lib providers::
cargo test -q -p mason-daemon --test it provider_api::
cargo test -q -p mason-pipeline provider_cmd::
bash scripts/check-spdx.sh >/dev/null
echo "OK s2041"
