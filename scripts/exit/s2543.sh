#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2543 exit test: secrets an agent says and a test prints are kept in no journal, log or
# logs page (the shared redactor on every sink), and the redactor's own shapes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# (CI sets MASON_TESTS_ALREADY_RAN after `cargo test --workspace`.)
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -p mason-core redact::
  cargo test -p mason-daemon --test it redact_sinks
fi
echo "s2543 OK"
