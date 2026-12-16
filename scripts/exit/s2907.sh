#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2907 exit test: the store moves to [store] dir once, with its WAL, and a failed copy keeps the original (#2936).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2907.md
cargo test -q -p mason-daemon --lib -- \
  store_move::tests::a_configured_dir_moves_the_store_with_its_wal \
  store_move::tests::a_second_start_does_not_move_it_again \
  store_move::tests::a_failed_copy_leaves_the_original_in_use \
  store_move::tests::the_store_dir_setting_is_read_from_daemon_toml
echo "OK s2907"
