#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Alert when a MASON node runs more than one task at once (docs/nodes.md, "One task at a time").
# Run it on the node, as often as you like (launchd StartInterval, cron, or by hand):
#   sh scripts/node-one-task-check.sh [USER] [--say]
# Exit 0: at most one `step-host` of USER (default: the current user) is running. Exit 1: more,
# the pids and ages are printed, and with --say the Mac says so. Read-only: it kills nothing.
user=""
say=0
for a in "$@"; do
  case "$a" in
    --say) say=1 ;;
    *) user="$a" ;;
  esac
done
[ -n "$user" ] || user=$(id -un)
# A step host's command line holds `step-host --dir <dir>`; the host's own children do not
# repeat it, so each match is one task's host.
hosts=$(/bin/ps -axo pid=,user=,etime=,command= |
  awk -v u="$user" '$2 == u && /step-host --dir / {print $1, $3}')
n=$(printf '%s' "$hosts" | grep -c .)
if [ "$n" -le 1 ]; then
  exit 0
fi
echo "node-one-task-check: $n step-hosts of $user are running (the cap is 1):"
printf '%s\n' "$hosts" | awk '{print "  pid=" $1 " age=" $2}'
if [ "$say" = 1 ]; then
  /usr/bin/say "This Mason node is running $n tasks at once" >/dev/null 2>&1 || true
fi
exit 1
