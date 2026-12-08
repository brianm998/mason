#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2134 exit test: `create` makes a repository from a Blueprint, locally and with a bare remote,
# with .mason/ on the base branch and a valid overlay; with no git identity it uses the stand-in.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2134.md
cargo test -q -p mason-onboard create_
empty=$(mktemp -d)
trap 'rm -rf "$empty"' EXIT
: > "$empty/gitconfig"
HOME="$empty" GIT_CONFIG_GLOBAL="$empty/gitconfig" GIT_CONFIG_NOSYSTEM=1 \
  cargo test -q -p mason-onboard create_makes_the_starter_commit
echo "OK s2134"
