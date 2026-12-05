#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1654 exit test: docs/releases.md defines every term the releases series uses.
set -euo pipefail
cd "$(dirname "$0")/../.."
fail=0
doc=docs/releases.md
for f in "$doc" docs/decisions/1644-releases.md docs/stages/s1654.md; do
  [ -f "$f" ] || { echo "missing $f"; fail=1; }
done
[ -f "$doc" ] || exit 1
for t in train build "build number" version draft public superseded discarded failed \
  ready failed-before-upload failed-after-upload unconfirmed cancelled \
  releasable gate bump push destinations; do
  grep -qF "\`$t\`" "$doc" || { echo "$doc: term \`$t\` not defined"; fail=1; }
done
for t in visibility outcome; do
  grep -qF "\`$t\`" "$doc" || { echo "$doc: term \`$t\` not defined"; fail=1; }
done
for n in $(seq 1 15); do
  grep -qE "^- \*\*C$n\*\* " "$doc" || { echo "$doc: contract item C$n missing"; fail=1; }
done
c=$(grep -cE '^- \*\*C[0-9]+\*\* ' "$doc" || true)
[ "$c" -eq 15 ] || { echo "$doc: expected 15 contract items, found $c"; fail=1; }
grep -q '^## Not verified' docs/stages/s1654.md || { echo "stage note lacks Not verified"; fail=1; }
exit "$fail"
