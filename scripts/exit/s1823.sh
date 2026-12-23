#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1823 exit test (#2032): a node keeps builds warm.
#  1. A node (a real `Jobs` on its own data folder) gives two landing checks of one tier the same
#     slot, and after the node restarts gives a task's check the slot it had before.
#  2. The slot map round-trips through its file and drops slots that are gone.
#  3. `build`, clippy and the project's test command name one build directory, in a scratch checkout.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib node_run::tests::a_job_with_a_key
cargo test -q -p mason-daemon --lib node_run::tests::the_slot_map
cargo test -q -p mason-daemon --lib node_run::tests::a_jobs_kind_key
cargo test -q -p mason-daemon --test it node_warm_slots

root=$(mktemp -d /tmp/mason-s1823.XXXXXX)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/checkout/scripts"
cp scripts/build-suite.sh scripts/clippy-suite.sh scripts/lib-target-dir.sh "$root/checkout/scripts/"
cd "$root/checkout"
# Both suite scripts find their checkout with git (#2380), so the scratch one is a repository.
git init -q
# The test command's own directory: the words of the registration's `test`, evaluated here.
want=$(sh -c 'printf "%s\n" "$HOME/.cache/mason-target/$(basename "$PWD")"')
got_build=$(env -u CARGO_TARGET_DIR bash scripts/build-suite.sh --print-target-dir)
got_clippy=$(env -u CARGO_TARGET_DIR bash scripts/clippy-suite.sh --print-target-dir)
[ "$got_build" = "$want" ] || { echo "build-suite names $got_build, test names $want" >&2; exit 1; }
[ "$got_clippy" = "$want" ] || { echo "clippy-suite names $got_clippy, test names $want" >&2; exit 1; }
echo "OK s1823"
