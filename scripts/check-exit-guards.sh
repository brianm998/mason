#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# An exit script that runs `swift test|build` must test MASON_SKIP_SWIFT, and one that runs
# `gradle` must test MASON_SKIP_COMPOSE: CI's Linux exit-scripts job sets both because the
# monitor clients have jobs of their own (decision 0443). A script marked `# mason: cargo-only` must
# hold only cargo test lines (#1281). Only commands count: a comment, or
# a name inside a grep or sed pattern, does not.
# Nothing is piped into `grep -q`: it exits at its first match, and under pipefail the SIGPIPEd
# writer turned that match into "no match" now and then (s3856). Here-strings have no writer.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail=0
members=$(awk '/^\[package\]/{p=1;next} /^\[/{p=0} p && /^name *=/{gsub(/.*= *"|"$/,""); print}' crates/*/Cargo.toml)
lead='(^|[(&;|`]|\$\()[[:space:]]*'
# The runners read `# mason:` marks as whole lines (#1281, #3879): a misspelled one would be ignored.
bad=$(awk '/^[[:space:]]*#[[:space:]]*mason[[:space:]]*:/ && $0 != "# mason: cargo-only" && $0 != "# mason: alone" { print FILENAME ":" FNR ":" $0 }' scripts/exit/*.sh)
if [ -n "$bad" ]; then
  printf '%s\n' "$bad" | sed 's/$/  <- unknown mark: write exactly `# mason: cargo-only` or `# mason: alone`/' >&2
  fail=1
fi
for f in scripts/exit/*.sh; do
  case "$f" in *-real.sh|*-manual.sh) continue ;; esac # run-exit-scripts.sh skips these
  # #1281: a script marked `# mason: cargo-only` is answered from the cargo suite's run, so the mark
  # must stay true: nothing but cargo test lines.
  if grep -qxF '# mason: cargo-only' "$f"; then
    why=$(bash scripts/cargo-only.sh problems "$f")
    [ -z "$why" ] || { printf '%s: marked cargo-only but %s (remove the '"'"'# mason: cargo-only'"'"' line so the script runs whole; do not delete the other line)\n' "$f" "$why" >&2; fail=1; }
  fi
  code=$(grep -vE '^[[:space:]]*#' "$f" || true)
  while IFS= read -r hit; do
    [ -n "$hit" ] || continue
    name=${hit##* }
    grep -qx -- "$name" <<<"$members" \
      || { echo "$f: cargo -p $name is not a package under crates/" >&2; fail=1; }
  done <<EOF
$(printf '%s\n' "$code" | grep -E '(^|[^[:alnum:]_])cargo ' | grep -v 'guard-ok' | grep -oE '(-p|--package)[ =][A-Za-z0-9_-]+' | sed 's/=/ /')
EOF
  if grep -qE "${lead}swift (test|build)" <<<"$code"; then
    grep -q 'MASON_SKIP_SWIFT' <<<"$code" \
      || { echo "$f: runs swift without testing MASON_SKIP_SWIFT" >&2; fail=1; }
  fi
  if grep -qE "${lead}gradle " <<<"$code"; then
    grep -q 'MASON_SKIP_COMPOSE' <<<"$code" \
      || { echo "$f: runs gradle without testing MASON_SKIP_COMPOSE" >&2; fail=1; }
  fi
done
[ "$fail" -eq 0 ] && echo "exit-script guards ok"
exit "$fail"
