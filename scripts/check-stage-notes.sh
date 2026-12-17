#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #2880: every docs/stages/s<digits>.md has a line starting `Summary: `, except the notes listed in
# docs/stages/summary-exempt.txt (one file name per line; the list may only shrink). One test line
# per note, so a base-red excusal works by name. This replaces the per-script
# `grep -q '^Summary: ' docs/stages/sN.md` lines of the exit scripts. Reads files only.
# STAGE_NOTES_ROOT overrides the repository root (the tests use a scratch tree).
set -euo pipefail
cd "${STAGE_NOTES_ROOT:-$(git rev-parse --show-toplevel)}"
exempt=docs/stages/summary-exempt.txt
bad=0
for f in docs/stages/s*.md; do
  n=$(basename "$f")
  case "$n" in s[0-9]*.md) ;; *) continue ;; esac
  case "${n%.md}" in *[!s0-9]*) continue ;; esac
  if grep -q '^Summary: ' "$f"; then
    echo "test stage_note_summary::${n%.md} ... ok"
  elif [ -f "$exempt" ] && grep -qxF -- "$n" "$exempt"; then
    echo "test stage_note_summary::${n%.md} ... ok"
  else
    echo "test stage_note_summary::${n%.md} ... FAILED"
    echo "  $f has no line starting 'Summary: '" >&2
    bad=1
  fi
done
exit $bad
