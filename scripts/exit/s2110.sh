#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# The pipeline-review chat (s2110, task 2081): a daemon with a scripted provider opens a review
# chat, sees it propose, takes the owner's approval of two items without enqueuing, and ends
# with two proposed tasks and the notice naming them.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-adapter-api --lib review
cargo test -q -p mason-daemon --test it review_chat::
echo "s2110 OK"
