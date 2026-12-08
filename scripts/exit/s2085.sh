#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2085 exit test (#1697): release notes for every draft. Two drafts are made over a scratch
# repository with a scripted agent in place of a session and a provider that records the bodies;
# the first is published. The second draft's notes are then written again and no longer list the
# first one's changes; an edited body is left alone and flagged "may repeat" (stale_for); with the
# agent failing the notes are the plain list of titles and the build stays ready.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2085.md
grep -q 'Not verified' docs/stages/s2085.md
test -f docs/decisions/1860-release-notes.md
cargo test -q -p mason-releases --test notes
cargo test -q -p mason-daemon --test it release_notes::exit_ -- --test-threads 1
echo "OK s2085"
