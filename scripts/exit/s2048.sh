#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2048 exit test (#1698): the owner's commands on the release runner, from the HTTP router with
# the fake provider over a scratch repository with an origin. A start takes the default version
# and the next build number; a build failed after upload is retried (the same build, its failed
# jobs run again) or, after clear-failed, started anew with the same version and the next number;
# a viewer is refused every command; a dry run leaves no tag, draft, bump or build number.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2048.md
grep -q 'Not verified' docs/stages/s2048.md
test -f docs/decisions/1823-release-owner-commands.md
cargo test -q -p mason-daemon --test it release_commands::exit_ -- --test-threads 1
cargo test -q -p mason-pipeline release::tests
echo "OK s2048"
