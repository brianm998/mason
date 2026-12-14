#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2773 exit test: Codex input excludes the cached tokens (decision 2548).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2773.md
cargo test -q -p mason-adapters --lib -- codex::tests::a_plain_run_has_text_tokens_and_no_cost codex::tests::turns_add_up_the_corrected_figures
echo "OK s2773"
