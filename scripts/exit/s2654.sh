#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2654 exit test (#2648): windows-check is defined in the landing tier on a Windows runner.
# Not covered: a real Windows run (no Windows runner here).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^\[suite.windows-check\]' .mason/mason.toml
grep -q '^runs_on = "windows-2022"' .mason/mason.toml
grep -q 'suites = \["windows-check"\]' .mason/landing.toml
grep -q '^Summary: ' docs/stages/s2654.md
cargo test -q -p mason-conformance --test windows_check
