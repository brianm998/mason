#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1418 exit test: crash intake (decision 1408). The pure rules, the Sentry adapter against
# recorded answers, the intake job against a fake service, and a real masond against a fake
# Sentry on loopback.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1418.md
cargo test -q -p mason-core --lib crash::
cargo test -q -p mason-adapters --lib sentry::
cargo test -q -p mason-daemon --lib a_crash_service_is_read_from_services_crash
cargo test -q -p mason-daemon --test it crash_intake::
# Named -real because it runs a real masond. It needs no real service, so it runs from here
# (the runner itself skips -real scripts).
bash scripts/exit/s1418-real.sh
echo "OK s1418"
