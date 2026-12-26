#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1035 exit test: the scripts red on ubuntu shard 5/6 (s22; s244 was deleted by #2882, s728 as cargo-only) are named in
# weights.txt and none of them asserts on elapsed time. They run as their own shard entries, so they
# are not run again here.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^s728\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
for n in 22; do
    grep -q "^s$n " scripts/exit/weights.txt || { echo "weights.txt has no entry for s$n" >&2; exit 1; }
    # wait loops bounded by $SECONDS are timeouts, not assertions; flag only a measured duration compared to a limit
    if grep -nE '(elapsed|took|duration|dur)[a-z_]* *-(lt|le|gt|ge)' "scripts/exit/s$n.sh" | grep -q .; then
        echo "s$n.sh has a timing assertion" >&2; exit 1
    fi
done
echo "s1035 OK"
