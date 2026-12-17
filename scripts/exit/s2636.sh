#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2636 exit test (#2649): a recorded SwiftPM compile-failure log goes through the feedback
# builder and its first compiler error line appears.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib a_swiftpm_compile_failure_shows_its_error_before_the_tail
