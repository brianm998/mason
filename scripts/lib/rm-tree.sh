# SPDX-License-Identifier: GPL-3.0-or-later
# rm_tree DIR: remove a scratch directory whose last writers may still be ending. `kill -9` of a test
# daemon returns before the git it started is gone, and a file made while rm walks the tree leaves
# "Directory not empty". Tries again up to 50 times, 0.2 s apart; a tree that still cannot be removed
# is an error, with rm's own message.
rm_tree() {
  local i=0
  while [ "$i" -lt 50 ]; do
    if rm -rf "$1" 2>/dev/null; then return 0; fi
    sleep 0.2
    i=$((i + 1))
  done
  rm -rf "$1"
}
