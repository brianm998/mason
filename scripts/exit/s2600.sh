#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2600 exit test: an https project without a credential_helper is flagged, helpers are scoped
# per remote, and a credential refusal is an auth failure (decision 2375).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2600.md
cargo test -q -p mason-landing auth_tests
cargo test -q -p mason-daemon --test ssh_keys an_https_project_without_a_helper
echo "OK s2600"
