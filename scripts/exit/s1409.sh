#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1409 exit test: a scripted-agent run reaches the review round cap both ways. With no blocking
# finding left it ends landed with proposals; with one it waits on a card, and each of the three
# answers does what it says. A real daemon with the fake agent; no model, no network.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it review_cap:: -- --quiet
echo "s1409 passed"
