#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Prints the runnable exit scripts (scripts/exit/*.sh, not -real/-manual) a run executes, one path
# per line (decision 1658, which replaced the word rules of s669, s785 and s1089).
#
# This script does not choose. The daemon chooses, from the coverage map it measured (the functions
# and files each script executed, and the files it opened: crates/daemon/src/exitcov.rs), and
# hands the choice over as a file: MASON_EXIT_SELECTION_FILE for a run on this machine, else
# .mason/exit-selection.txt in the snapshot a runner got. In the file, `#` lines are reasons, `all`
# means every script, and any other line is a script to run. A run without the file (nothing
# measured yet, or no daemon) runs every script: never a guess from the words of a change.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"
all=$(ls scripts/exit/*.sh 2>/dev/null | grep -Ev -- '-(real|manual)\.sh$' || true)
[ -n "$all" ] || exit 0
sel=${MASON_EXIT_SELECTION_FILE:-.mason/exit-selection.txt}
if [ ! -f "$sel" ]; then
  echo "exit-scripts: no selection from the daemon; running all $(printf '%s\n' "$all" | wc -l | tr -d ' ')" >&2
  printf '%s\n' "$all"
  exit 0
fi
sed -n 's/^# \(exit-scripts: .*\)$/\1/p' "$sel" >&2
if grep -qx 'all' "$sel"; then
  printf '%s\n' "$all"
  exit 0
fi
# In the file's order, each once: the daemon writes the change's own scripts first, and a run that
# runs out of time must cut the last ones (#3879). Never sorted.
grep -v '^#' "$sel" | grep -v '^[[:space:]]*$' | awk '!seen[$0]++' | while IFS= read -r s; do
  case "$s" in *-real.sh|*-manual.sh) continue ;; esac
  [ -e "$s" ] && echo "$s"
done
exit 0
