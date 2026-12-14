#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2583 exit test: the daemon's module lists are generated from the directories, and the lists
# the compiled `it` binary and `mason_daemon` hold equal the files.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-modlist
inventory=$(cargo test -p mason-daemon --test it module_list::)
echo "$inventory"
for test in every_file_in_tests_it_is_a_module_of_the_it_binary every_source_file_of_the_daemon_is_a_module_of_the_library; do
  if ! grep -Fxq "test module_list::$test ... ok" <<< "$inventory"; then
    echo "FAIL: inventory test $test did not pass" >&2
    exit 1
  fi
done
standalone=$(cargo test -p mason-daemon --test fold_recheck_beats -- --list --format terse)
if ! grep -Eq '^fold_recheck_beats::a_fold_re_check_on_github_shows_on_every_member_and_is_no_stall: test$' <<< "$standalone"; then
  echo "FAIL: standalone fold_recheck_beats target did not register its test" >&2
  exit 1
fi
# No hand-kept `mod` line is left in either list.
if grep -Eq '^(pub )?mod [a-z0-9_]+;' crates/daemon/src/lib.rs; then
  echo "FAIL: crates/daemon/src/lib.rs has a hand-written mod line" >&2
  exit 1
fi
extra=$(grep -E '^mod [a-z0-9_]+;' crates/daemon/tests/it/main.rs | grep -v '^mod support;' || true)
if [ -n "$extra" ]; then
  echo "FAIL: crates/daemon/tests/it/main.rs has hand-written mod lines: $extra" >&2
  exit 1
fi
echo "s2583 ok"
