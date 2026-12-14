#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2720 exit test: set_notes keeps the draft's tag and untagged drafts are repaired.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2720.md
cargo test -q -p mason-adapters --test github_release -- set_notes_sends_the_tag untagged_draft
echo "OK s2720"
