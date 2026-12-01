#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1469 exit test: a build suite red at one location, red at the base under another checkout
# root, ends excused as base-red and names the location once, relative to the repository; it
# matches the suite's `build` entry; a location that builds at the base is the change's; a stale
# entry with no fix task gets exactly one.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- exhausted::tests
cargo test -q -p mason-daemon --test it -- testing::a_build_red_at_the_base testing::a_location_that_builds_at_the_base testing::a_stale_known_red_entry
echo "s1469 passed"
