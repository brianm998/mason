# SPDX-License-Identifier: GPL-3.0-or-later
# Source this, then give a daemon its test config: `MASON_TEST_CONFIG="$(test_config key=value ...)"
# "$bin/masond" ...`. The file holds the config this shell inherited (the runner's CPU pin) and then
# the lines given, so a later line for a key wins. The daemon reads it only when built with
# `--features mason-daemon/test-config`; see crates/daemon/src/testcfg.rs for the keys.
test_config() {
  local f
  f=$(mktemp "${root:-${TMPDIR:-/tmp}}/test-config.XXXXXX") || return 1
  { [ -z "${MASON_TEST_CONFIG:-}" ] || cat "$MASON_TEST_CONFIG"; printf '%s\n' "$@"; } > "$f"
  printf '%s\n' "$f"
}
