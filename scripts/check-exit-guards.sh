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
# Scan logical commands, including continuations and command substitutions.
# Keep this in the guard: its integration tests copy just this file into a tiny repo.
python3 -I - scripts/exit/*.sh <<'PY' || fail=1
import pathlib, re, shlex, sys

# Shrink only. Pin each launch, not an entire script. s18 belongs to #3751,
# s51 and s87 exercise port conflicts, the real/manual scripts use host accounts.
exceptions = {
    ('s06-real.sh', '"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --sweep-ms 3600000 2>"$root/masond.log" &'),
    ('s18.sh', '"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &'),
    ('s22-real.sh', '"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --owner "${USER:-owner}" 2>>"$root/masond.log" &'),
    ('s25-real.sh', '"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" 2>"$root/masond.log" &'),
    ('s51.sh', '"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 4 --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" "$@" 2>>"$root/masond.log" &'),
    ('s51.sh', '"$bin/masond" --data-dir "$root/d" --config-dir "$root/c" --max-concurrent 4 --heartbeat-ms 100 --sweep-ms 3600000 2>"$root/taken.log"'),
    ('s87.sh', 'set +e; "$bin/masond" "${args[@]}" --port "$port" 2>"$root/err$i"; code=$?; set -e'),
    ('s87.sh', 'set +e; "$bin/masond" "${args[@]}" --port "$port" 2>/dev/null; set -e'),
}
failed = False
for file in sys.argv[1:]:
    path = pathlib.Path(file)
    sourced = clean = False
    pending = ""
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if not pending:
            start = number
        pending += line
        if pending.endswith("\\"):
            pending = pending[:-1]
            continue
        line, pending = pending.strip(), ""
        if not line or line.startswith("#"):
            continue
        if re.match(r"^(source|\.)\s+.*lib/e2e\.sh", line):
            sourced = True
        if sourced and re.match(r"^e2e_(env|root)\s", line):
            clean = True
        if "masond" not in line and "e2e_daemon" not in line:
            continue
        try:
            words = shlex.split(line, comments=True)
        except ValueError:
            continue  # multiline quoted prose
        for i, word in enumerate(words):
            exe = word.split("$(")[-1].rstrip(";")
            if re.match(r"^\w+=", word) and not re.search(r"\$\([^)]*$", word):
                continue
            helper = exe == "e2e_daemon"
            if not helper and exe.split("/")[-1] not in ("masond", "$masond", "${masond}"):
                continue
            if i and "$(" not in word and words[i-1] not in ("if", "then", "do", "!", "env", "exec", "command", "&&", "||", "{", "|") and not words[i-1].endswith(";") and "=" not in words[i-1]:
                continue
            args = words[i+1:]
            if args and args[0].startswith(("exitcov-", "covmap-", "--version", "--help")):
                continue
            key = (path.name, line)
            if key in exceptions and (clean or path.name not in ("s51.sh", "s87.sh")):
                exceptions.remove(key)
                continue
            ports = [args[j+1] if a == "--port" and j+1 < len(args) else a.partition("=")[2]
                     for j,a in enumerate(args) if a == "--port" or a.startswith("--port=")]
            if not clean or (not helper and ports != ["0"]) or (helper and ports):
                print(f"{file}:{start}: start masond after sourcing scripts/lib/e2e.sh and calling e2e_root or e2e_env, with --port 0 (implicit in e2e_daemon)", file=sys.stderr)
                failed = True
sys.exit(failed)
PY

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
