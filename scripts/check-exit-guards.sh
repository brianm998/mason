#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# An exit script that runs `swift test|build` must test MASON_SKIP_SWIFT, and one that runs
# `gradle` must test MASON_SKIP_COMPOSE: CI's Linux exit-scripts job sets both because the
# monitor clients have jobs of their own (decision 0443). A script marked `# mason: cargo-only` must
# hold only cargo test lines (#1281). A script that starts or calls a test daemon must drop the
# inherited MASON_RUN_TOKEN first (source scripts/lib/e2e.sh, or unset it), and no wait for that
# daemon may be without a give-up limit (stage s901867). Only commands count: a comment, or
# a name inside a grep or sed pattern, does not.
# Each script is read with builtins only: several processes per script kept the kernel busy.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail=0
members=$(awk '/^\[package\]/{p=1;next} /^\[/{p=0} p && /^name *=/{gsub(/.*= *"|"$/,""); print}' crates/*/Cargo.toml)
lead='(^|[(&;|`]|\$\()[[:space:]]*'
cargo_re='(^|[^[:alnum:]_])cargo '
pkg_re='(-p|--package)[ =]([A-Za-z0-9_-]+)'
swift_re="${lead}swift (test|build)"
gradle_re="${lead}gradle "
daemon_re='--data-dir|e2e_daemon |(\$\{?bin\}?|debug)"?/masond([^[:alnum:]_-]|$)'
drop_re='^[[:space:]]*((\.|source)[[:space:]].*lib/e2e\.sh|unset([[:space:]]+[A-Za-z0-9_]+)*[[:space:]]+MASON_RUN_TOKEN([[:space:]]|$))'
wait_re='^[[:space:]]*(until|while)[[:space:]].*( status >|daemon\.json)'
done_re='(^[[:space:]]*|;[[:space:]]*)done([[:space:];)]|$)'
# The runners read `# mason:` marks as whole lines (#1281, #3879): a misspelled one would be ignored.
bad=$(awk '/^[[:space:]]*#[[:space:]]*mason[[:space:]]*:/ && $0 != "# mason: cargo-only" && $0 != "# mason: alone" { print FILENAME ":" FNR ":" $0 }' scripts/exit/*.sh)
if [ -n "$bad" ]; then
  printf '%s\n' "$bad" | sed 's/$/  <- unknown mark: write exactly `# mason: cargo-only` or `# mason: alone`/' >&2
  fail=1
fi
# Every script, the real and manual ones too: a person or an agent runs those by hand.
for f in scripts/exit/*.sh; do
  dropped=0 told=0 n=0 wait_at=0 limited=0
  while IFS= read -r l || [ -n "$l" ]; do
    n=$((n + 1))
    [[ $l == *'#'* && ${l%%'#'*} != *[![:space:]]* ]] && continue
    [[ $l =~ $drop_re ]] && dropped=1
    if [ $dropped -eq 0 ] && [ $told -eq 0 ] && [[ $l =~ $daemon_re ]]; then
      echo "$f:$n: calls a test daemon with an inherited MASON_RUN_TOKEN (it answers 401): source scripts/lib/e2e.sh or unset MASON_RUN_TOKEN before this line" >&2
      told=1 fail=1
    fi
    if [[ $l =~ $wait_re ]]; then wait_at=$n limited=0; fi
    if [ $wait_at -ne 0 ]; then
      [[ $l != *SECONDS* ]] || limited=1
      if [[ $l =~ $done_re ]]; then
        [ $limited -eq 1 ] || { echo "$f:$wait_at: waits for the test daemon with no give-up limit: use daemon_wait (scripts/lib/e2e.sh)" >&2; fail=1; }
        wait_at=0
      fi
    fi
  done < "$f"
done
for f in scripts/exit/*.sh; do
  case "$f" in *-real.sh|*-manual.sh) continue ;; esac # run-exit-scripts.sh skips these
  marked=0 swift=0 gradle=0 skip_swift=0 skip_compose=0 packages=
  while IFS= read -r l || [ -n "$l" ]; do
    [ "$l" != '# mason: cargo-only' ] || marked=1
    [[ $l == *'#'* && ${l%%'#'*} != *[![:space:]]* ]] && continue
    [[ $l != *MASON_SKIP_SWIFT* ]] || skip_swift=1
    [[ $l != *MASON_SKIP_COMPOSE* ]] || skip_compose=1
    [[ $l =~ $swift_re ]] && swift=1
    [[ $l =~ $gradle_re ]] && gradle=1
    if [[ $l =~ $cargo_re && $l != *guard-ok* ]]; then
      while [[ $l =~ $pkg_re ]]; do
        packages="$packages ${BASH_REMATCH[2]}"
        l=${l#*"${BASH_REMATCH[0]}"}
      done
    fi
  done < "$f"
  # #1281: a script marked `# mason: cargo-only` is answered from the cargo suite's run, so the mark
  # must stay true: nothing but cargo test lines.
  if [ $marked -eq 1 ]; then
    why=$(bash scripts/cargo-only.sh problems "$f")
    [ -z "$why" ] || { printf '%s: marked cargo-only but %s (remove the '"'"'# mason: cargo-only'"'"' line so the script runs whole; do not delete the other line)\n' "$f" "$why" >&2; fail=1; }
  fi
  for name in $packages; do
    [[ $'\n'$members$'\n' == *$'\n'"$name"$'\n'* ]] \
      || { echo "$f: cargo -p $name is not a package under crates/" >&2; fail=1; }
  done
  if [ $swift -eq 1 ] && [ $skip_swift -eq 0 ]; then
    echo "$f: runs swift without testing MASON_SKIP_SWIFT" >&2; fail=1
  fi
  if [ $gradle -eq 1 ] && [ $skip_compose -eq 0 ]; then
    echo "$f: runs gradle without testing MASON_SKIP_COMPOSE" >&2; fail=1
  fi
done
[ "$fail" -eq 0 ] && echo "exit-script guards ok"
exit "$fail"
